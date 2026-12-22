use crate::error::AppError;
use crate::host::{AppEvent, Host};
use crate::storage::Storage;
use futures_lite::StreamExt;
use iroh::{Endpoint, EndpointId};
use iroh_gossip::{Event, GossipReceiver};
use protocol::{Pubkey, VerifiedIdentity, Visibility, now_millis, short_id, user_feed_topic};
use std::collections::HashSet;
use tokio::task::JoinSet;

type Resolution = (EndpointId, Result<VerifiedIdentity, AppError>);

/// Identity queries of neighbors running at the same time. A neighbor that comes up while
/// this many run is not queried; it is the next time it comes up.
const MAX_PENDING_QUERIES: usize = 16;

/// Receives neighbor events of the local user's own feed topic.
///
/// A neighbor is a follower's device. Its identity is queried in a separate task, so a
/// node that does not answer does not delay other events. Messages received on the topic
/// are ignored: content of the local user is never taken from the network.
async fn run_own_feed_listener(
    mut receiver: GossipReceiver,
    storage: std::sync::Arc<Storage>,
    endpoint: Endpoint,
    host: Host,
    my_id: Pubkey,
) {
    log::info!("[gossip-own] listener started for own feed neighbors");
    let mut resolutions: JoinSet<Resolution> = JoinSet::new();
    // The neighbors being queried, so that one that comes up again meanwhile is not
    // queried twice.
    let mut pending: HashSet<EndpointId> = HashSet::new();

    loop {
        tokio::select! {
            event = receiver.try_next() => match event {
                Ok(Some(Event::NeighborUp(endpoint_id))) => {
                    if resolutions.is_empty() {
                        pending.clear();
                    }
                    if pending.len() >= MAX_PENDING_QUERIES || !pending.insert(endpoint_id) {
                        continue;
                    }
                    let endpoint = endpoint.clone();
                    resolutions.spawn(async move {
                        (
                            endpoint_id,
                            crate::peer::query_identity(&endpoint, endpoint_id).await,
                        )
                    });
                }
                Ok(Some(Event::NeighborDown(endpoint_id))) => {
                    let transport_id = Pubkey::from(endpoint_id);
                    // An unresolved neighbor has no follower row.
                    if let Some(pubkey) =
                        storage.get_master_pubkey_for_transport(&transport_id).await
                    {
                        if let Err(e) = storage.set_follower_offline(&my_id, &pubkey).await {
                            log::error!("[gossip-own] failed to update follower: {e}");
                        }
                        host.emit(AppEvent::FollowerChanged(pubkey.clone()));
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    log::warn!("[gossip-own] own feed stream ended");
                    break;
                }
                Err(e) => {
                    log::error!("[gossip-own] own feed receiver error: {e}");
                    break;
                }
            },
            Some(joined) = resolutions.join_next(), if !resolutions.is_empty() => {
                if let Ok((endpoint_id, result)) = joined {
                    pending.remove(&endpoint_id);
                    record_follower(
                        &storage,
                        &host,
                        &my_id,
                        endpoint_id,
                        result,
                    )
                    .await;
                }
            }
        }
    }
}

/// Store the verified identity of a neighbor and record it as a follower.
///
/// A neighbor whose identity does not verify, or that is a device of the local user, is
/// not recorded.
async fn record_follower(
    storage: &Storage,
    host: &Host,
    my_id: &Pubkey,
    endpoint_id: EndpointId,
    result: Result<VerifiedIdentity, AppError>,
) {
    let identity = match result {
        Ok(identity) => identity,
        Err(e) => {
            log::debug!(
                "[gossip-own] identity of neighbor {} not verified: {e}",
                endpoint_id.fmt_short()
            );
            return;
        }
    };
    let pubkey = identity.master_pubkey.clone();
    if pubkey == my_id {
        return;
    }
    match storage.is_blocked(&pubkey).await {
        Ok(false) => {}
        Ok(true) => return,
        Err(e) => {
            log::error!("[gossip-own] moderation lookup failed: {e}");
            return;
        }
    }
    if let Err(e) = storage.cache_peer_identity(&identity).await {
        log::warn!(
            "[gossip-own] not caching identity of {}: {e}",
            short_id(&pubkey)
        );
        return;
    }

    let now = now_millis();
    match storage.record_gossip_follower(my_id, &pubkey, now).await {
        Ok(None) => {
            log::info!(
                "[gossip-own] not recording {} as follower: too many followers",
                short_id(&pubkey)
            );
            if let Err(e) = storage.forget_unreferenced_identity(&pubkey).await {
                log::warn!("[gossip-own] failed to forget an identity: {e}");
            }
        }
        Ok(Some(is_new)) => {
            host.emit(AppEvent::FollowerChanged(pubkey.clone()));
            if is_new {
                log::info!("[gossip-own] new follower {}", short_id(&pubkey));
                let _ = storage
                    .insert_notification("follower", &pubkey, None, None, now)
                    .await;
                host.emit(AppEvent::NewFollower(pubkey.clone()));
                host.emit(AppEvent::NotificationReceived);
            }
        }
        Err(e) => log::error!("[gossip-own] failed to store follower: {e}"),
    }
}

impl super::GossipService {
    pub async fn stop_own_feed(&self) {
        let mut inner = self.inner.lock().await;
        if let Some(handle) = inner.own_feed_handle.take() {
            handle.abort();
            inner.my_sender = None;
            log::info!("[gossip] stopped own feed topic");
        }
    }

    /// Open the own feed topic without reading the visibility. The caller has established
    /// that the local user is, or is becoming, Public.
    pub(super) async fn start_own_feed_unconditional(&self) -> Result<(), AppError> {
        let mut inner = self.inner.lock().await;
        if inner
            .own_feed_handle
            .as_ref()
            .is_some_and(|h| !h.is_finished())
        {
            return Ok(());
        }

        let my_id = self.identity.read().await.master_pubkey.clone();
        let topic = user_feed_topic(&my_id);
        log::info!("[gossip] starting own feed topic for {}", short_id(&my_id));

        let topic_handle = self.gossip.subscribe(topic, vec![]).await?;
        let (sender, receiver) = topic_handle.split();
        inner.my_sender = Some(sender);

        inner.own_feed_handle = Some(tokio::spawn(run_own_feed_listener(
            receiver,
            self.storage.clone(),
            self.endpoint.clone(),
            self.host.clone(),
            my_id,
        )));
        Ok(())
    }

    /// Open the own feed topic if the stored visibility is Public, and close it otherwise.
    /// Used after a profile from another device of the user was stored.
    pub async fn apply_stored_visibility(&self) -> Result<(), AppError> {
        if self.my_visibility().await? == Visibility::Public {
            self.start_own_feed_unconditional().await
        } else {
            self.stop_own_feed().await;
            Ok(())
        }
    }

    /// Open the own feed topic if the local user's visibility is Public.
    /// Returns an error, and opens nothing, if the visibility cannot be read.
    pub async fn start_own_feed(&self) -> Result<(), AppError> {
        let visibility = self.my_visibility().await?;
        if visibility != Visibility::Public {
            log::info!("[gossip] skipping own feed topic (visibility={visibility})");
            return Ok(());
        }
        self.start_own_feed_unconditional().await
    }
}
