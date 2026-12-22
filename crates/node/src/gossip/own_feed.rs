use crate::error::AppError;
use crate::host::{AppEvent, Host};
use crate::storage::Storage;
use futures_lite::StreamExt;
use iroh::{Endpoint, EndpointId};
use iroh_gossip::{Event, Gossip, GossipReceiver, TopicId};
use protocol::{Pubkey, VerifiedIdentity, Visibility, now_millis, short_id, user_feed_topic};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

type Resolution = (EndpointId, Result<VerifiedIdentity, AppError>);

/// Identity queries of neighbors running at the same time. A neighbor that comes up while
/// this many run is not queried; it is the next time it comes up.
const MAX_PENDING_QUERIES: usize = 16;

/// Time after which the identity (device list and profile) of a known follower is queried
/// again when one of its devices comes up as a neighbor. Within it, a known follower is
/// only marked online.
const FOLLOWER_IDENTITY_REFRESH: Duration = Duration::from_secs(6 * 60 * 60);

/// Receives neighbor events of the local user's own feed topic.
///
/// A neighbor is a follower's device. A NodeId that `peer_transports` maps to a recorded
/// follower marks that follower online at once; its identity is queried only if it was
/// not within `FOLLOWER_IDENTITY_REFRESH`. The identity of any other neighbor is queried,
/// in a separate task, so a node that does not answer does not delay other events. A
/// follower is offline once none of its devices is a neighbor. Messages received on the
/// topic are ignored: content of the local user is never taken from the network.
struct OwnFeedListener {
    storage: Arc<Storage>,
    endpoint: Endpoint,
    host: Host,
    gossip: Gossip,
    topic: TopicId,
    my_id: Pubkey,
    resolutions: JoinSet<Resolution>,
    /// The neighbors being queried, so that one that comes up again meanwhile is not
    /// queried twice.
    pending: HashSet<EndpointId>,
    /// The current neighbors that are devices of a recorded follower.
    followers: HashMap<EndpointId, Pubkey>,
    /// When the identity of a follower was last queried by this listener.
    refreshed: HashMap<Pubkey, Instant>,
}

impl OwnFeedListener {
    async fn run(mut self, mut receiver: GossipReceiver) {
        log::info!("[gossip-own] listener started for own feed neighbors");
        loop {
            tokio::select! {
                event = receiver.try_next() => match event {
                    Ok(Some(Event::NeighborUp(endpoint_id))) => {
                        self.neighbor_up(endpoint_id).await;
                    }
                    Ok(Some(Event::NeighborDown(endpoint_id))) => {
                        self.neighbor_down(endpoint_id).await;
                    }
                    Ok(Some(Event::Lagged)) => {
                        if let Some(fresh) = self.resubscribe().await {
                            receiver = fresh;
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
                Some(joined) = self.resolutions.join_next(), if !self.resolutions.is_empty() => {
                    if let Ok((endpoint_id, result)) = joined {
                        self.pending.remove(&endpoint_id);
                        // A neighbor that went down while it was queried is not recorded
                        // as online; it is the next time it comes up.
                        if receiver.neighbors().any(|n| n == endpoint_id) {
                            self.record_follower(endpoint_id, result).await;
                        }
                    }
                }
            }
        }
    }

    async fn neighbor_up(&mut self, endpoint_id: EndpointId) {
        if self.resolutions.is_empty() {
            self.pending.clear();
        }
        let transport_id = Pubkey::from(endpoint_id);
        let known = match self
            .storage
            .try_get_master_pubkey_for_transport(&transport_id)
            .await
        {
            Ok(known) => known,
            Err(e) => {
                log::error!("[gossip-own] transport NodeId lookup failed: {e}");
                None
            }
        };
        if let Some(pubkey) = known {
            if pubkey == self.my_id {
                return;
            }
            match self.storage.is_blocked(&pubkey).await {
                Ok(false) => {}
                Ok(true) => return,
                Err(e) => {
                    log::error!("[gossip-own] moderation lookup failed: {e}");
                    return;
                }
            }
            match self
                .storage
                .set_follower_online(&self.my_id, &pubkey, now_millis())
                .await
            {
                Ok(Some(changed)) => {
                    self.followers.insert(endpoint_id, pubkey.clone());
                    if changed {
                        self.host.emit(AppEvent::FollowerChanged(pubkey.clone()));
                    }
                    if self
                        .refreshed
                        .get(&pubkey)
                        .is_some_and(|at| at.elapsed() < FOLLOWER_IDENTITY_REFRESH)
                    {
                        return;
                    }
                }
                // Not a follower: the identity query below records it.
                Ok(None) => {}
                Err(e) => log::error!("[gossip-own] failed to update follower: {e}"),
            }
        }
        if self.pending.len() >= MAX_PENDING_QUERIES || !self.pending.insert(endpoint_id) {
            return;
        }
        let endpoint = self.endpoint.clone();
        self.resolutions.spawn(async move {
            (
                endpoint_id,
                crate::peer::query_identity(&endpoint, endpoint_id).await,
            )
        });
    }

    async fn neighbor_down(&mut self, endpoint_id: EndpointId) {
        // An unresolved neighbor has no follower row.
        let Some(pubkey) = self.followers.remove(&endpoint_id) else {
            return;
        };
        if self.followers.values().any(|other| *other == pubkey) {
            return;
        }
        match self
            .storage
            .set_follower_offline(&self.my_id, &pubkey)
            .await
        {
            Ok(true) => self.host.emit(AppEvent::FollowerChanged(pubkey)),
            Ok(false) => {}
            Err(e) => log::error!("[gossip-own] failed to update follower: {e}"),
        }
    }

    /// After `Event::Lagged` the receiver missed neighbor events, so its neighbor list
    /// can be wrong. A new subscription of the topic first reports every current neighbor
    /// with `NeighborUp`, so the followers are marked offline and the new receiver marks
    /// the connected ones online again. The topic stays joined meanwhile: the sender of
    /// the first subscription keeps it. Returns `None` if the subscription failed; the old
    /// receiver is kept then.
    async fn resubscribe(&mut self) -> Option<GossipReceiver> {
        log::warn!("[gossip-own] own feed events were missed; subscribing again");
        let receiver = match self.gossip.subscribe(self.topic, vec![]).await {
            Ok(topic) => topic.split().1,
            Err(e) => {
                log::error!("[gossip-own] failed to subscribe to the own feed again: {e}");
                return None;
            }
        };
        self.followers.clear();
        mark_followers_offline(&self.storage, &self.host, &self.my_id).await;
        Some(receiver)
    }

    /// Store the verified identity of a neighbor and record it as an online follower.
    ///
    /// A neighbor whose identity does not verify, or that is a device of the local user
    /// or of a blocked user, is not recorded.
    async fn record_follower(
        &mut self,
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
        let (storage, host, my_id) = (&self.storage, &self.host, &self.my_id);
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
                self.followers.insert(endpoint_id, pubkey.clone());
                self.refreshed.insert(pubkey.clone(), Instant::now());
                host.emit(AppEvent::FollowerChanged(pubkey.clone()));
                if is_new {
                    log::info!("[gossip-own] new follower {}", short_id(&pubkey));
                    host.emit(AppEvent::NewFollower(pubkey.clone()));
                    crate::ingest::notify(storage, host, "follower", &pubkey, None, None, now)
                        .await;
                }
            }
            Err(e) => log::error!("[gossip-own] failed to store follower: {e}"),
        }
    }
}

/// Mark every follower of `me` offline and emit `AppEvent::FollowerChanged` for each
/// that was online. Used when no own feed listener tracks the neighbors, or when its
/// knowledge of them is lost.
async fn mark_followers_offline(storage: &Storage, host: &Host, me: &Pubkey) {
    match storage.set_followers_offline(me).await {
        Ok(changed) => {
            for pubkey in changed {
                host.emit(AppEvent::FollowerChanged(pubkey));
            }
        }
        Err(e) => log::error!("[gossip-own] failed to mark followers offline: {e}"),
    }
}

impl super::GossipService {
    /// Close the own feed topic, and mark every follower offline: without the topic no
    /// follower is a neighbor.
    pub async fn stop_own_feed(&self) {
        let mut inner = self.inner.lock().await;
        if let Some(handle) = inner.own_feed_handle.take() {
            handle.abort();
            inner.my_sender = None;
            log::info!("[gossip] stopped own feed topic");
        }
        drop(inner);
        let my_id = self.identity.read().await.master_pubkey.clone();
        mark_followers_offline(&self.storage, &self.host, &my_id).await;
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

        // Online states left from an earlier listener, or an earlier run, are stale: the
        // new listener marks the followers that are neighbors.
        mark_followers_offline(&self.storage, &self.host, &my_id).await;
        let topic_handle = self.gossip.subscribe(topic, vec![]).await?;
        let (sender, receiver) = topic_handle.split();
        inner.my_sender = Some(sender);

        let listener = OwnFeedListener {
            storage: self.storage.clone(),
            endpoint: self.endpoint.clone(),
            host: self.host.clone(),
            gossip: self.gossip.clone(),
            topic,
            my_id,
            resolutions: JoinSet::new(),
            pending: HashSet::new(),
            followers: HashMap::new(),
            refreshed: HashMap::new(),
        };
        inner.own_feed_handle = Some(tokio::spawn(listener.run(receiver)));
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

    /// Open the own feed topic if the local user's visibility is Public; otherwise mark
    /// every follower offline, which an earlier run may have left online. Returns an
    /// error, and opens nothing, if the visibility cannot be read.
    pub async fn start_own_feed(&self) -> Result<(), AppError> {
        let visibility = self.my_visibility().await?;
        if visibility != Visibility::Public {
            log::info!("[gossip] skipping own feed topic (visibility={visibility})");
            let my_id = self.identity.read().await.master_pubkey.clone();
            mark_followers_offline(&self.storage, &self.host, &my_id).await;
            return Ok(());
        }
        self.start_own_feed_unconditional().await
    }
}
