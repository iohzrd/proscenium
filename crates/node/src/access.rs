//! What the node does when the device of a followed user does not serve a sync
//! (`AppError::NotAuthorized`), and what it knows about why.
//!
//! A Listed user serves approved followers and a Private user serves mutuals. The local
//! user can stop being one without doing anything: the followee blocked and unblocked
//! them, unfollowed them, or has not answered the follow request yet. The node then asks
//! to follow again by itself, at most once per `FOLLOW_AGAIN_INTERVAL` and user, and
//! keeps the answer as the followee's `FollowAccess`, which the profile page shows. If
//! the answer is an approval, the content is synced again at once. A follow request of
//! the user that is still pending counts as such a request: the sync that follows it is
//! refused, and asking again would change nothing.
//!
//! The states are stored (`follow_access`), so the profile page shows them after a start
//! too. When the node last asked by itself is kept in memory: after a start it asks again
//! at the first sync a device refuses.

use crate::constants::{FOLLOW_AGAIN_INTERVAL, MAX_NODE_IDS_TRIED};
use crate::error::AppError;
use crate::host::AppEvent;
use crate::state::AppState;
use crate::sync::{SyncOneResult, sync_one_peer};
use iroh::EndpointId;
use protocol::{FollowResponse, Pubkey, short_id};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

/// Why the posts of a followed user do not arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowAccess {
    /// The follow request awaits the user's approval.
    Pending,
    /// The user denied the follow request.
    Denied,
    /// The user approved the follow request and their device still does not serve the
    /// local user: their profile is Private and they do not follow the local user.
    NotFollowedBack,
    /// The user's device does not serve the local user, and a follow request did not
    /// reach it or was not answered.
    Refused,
}

impl FollowAccess {
    const ALL: [Self; 4] = [
        Self::Pending,
        Self::Denied,
        Self::NotFollowedBack,
        Self::Refused,
    ];

    /// The value stored in `follow_access.access`.
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Denied => "denied",
            Self::NotFollowedBack => "not_followed_back",
            Self::Refused => "refused",
        }
    }

    fn from_stored(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|access| access.as_str() == value)
    }
}

/// When the node last sent a follow request by itself to each user whose device did not
/// serve the local user.
#[derive(Default)]
pub(crate) struct Asked(Mutex<HashMap<Pubkey, Instant>>);

impl Asked {
    fn times(&self) -> std::sync::MutexGuard<'_, HashMap<Pubkey, Instant>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a follow request may be sent to `pubkey` now; if so, it counts as sent.
    fn start(&self, pubkey: &Pubkey) -> bool {
        let mut times = self.times();
        let now = Instant::now();
        if times
            .get(pubkey)
            .is_some_and(|asked| now.duration_since(*asked) < FOLLOW_AGAIN_INTERVAL)
        {
            return false;
        }
        times.insert(pubkey.clone(), now);
        true
    }

    /// A follow request was just sent to `pubkey`: none follows by itself for a while.
    fn mark(&self, pubkey: &Pubkey) {
        self.times().insert(pubkey.clone(), Instant::now());
    }

    /// Forget when `pubkey` was last asked.
    fn forget(&self, pubkey: &Pubkey) {
        self.times().remove(pubkey);
    }
}

/// The stored `FollowAccess` of `pubkey`, if the local user follows them.
pub(crate) async fn get(
    state: &AppState,
    pubkey: &Pubkey,
) -> Result<Option<FollowAccess>, AppError> {
    let me = state.identity.read().await.master_pubkey.clone();
    let stored = state.storage.get_follow_access(&me, pubkey).await?;
    Ok(stored.as_deref().and_then(FollowAccess::from_stored))
}

/// Store the `FollowAccess` of `pubkey` and tell the app if it changed. A state that
/// cannot be stored is logged: the sync or follow it comes from stands without it.
pub(crate) async fn set(state: &AppState, pubkey: &Pubkey, access: Option<FollowAccess>) {
    let stored = state
        .storage
        .set_follow_access(pubkey, access.map(FollowAccess::as_str))
        .await;
    match stored {
        Ok(true) => {
            log::info!("[access] {} is now {access:?}", short_id(pubkey));
            state
                .host
                .emit(AppEvent::FollowAccessChanged(pubkey.clone()));
        }
        Ok(false) => {}
        Err(e) => log::warn!("[access] storing the state of {}: {e}", short_id(pubkey)),
    }
}

/// The local user asked to follow `pubkey` and the follow stands: what a refused sync
/// taught about them no longer holds. With `pending`, the request awaits their approval,
/// which is why their posts do not arrive yet, and asking again would change nothing:
/// the request counts as the node's own.
pub(crate) async fn followed(state: &AppState, pubkey: &Pubkey, pending: bool) {
    if pending {
        state.asked.mark(pubkey);
    } else {
        state.asked.forget(pubkey);
    }
    set(state, pubkey, pending.then_some(FollowAccess::Pending)).await;
}

/// Let the node ask to follow `pubkey` again at the next sync their device refuses, as
/// if `FOLLOW_AGAIN_INTERVAL` had passed.
#[cfg(feature = "test-util")]
pub fn let_ask_again(state: &AppState, pubkey: &Pubkey) {
    state.asked.forget(pubkey);
}

/// Forget the state of `pubkey` after the local user unfollowed or blocked them.
pub(crate) async fn forget(state: &AppState, pubkey: &Pubkey) {
    state.asked.forget(pubkey);
    set(state, pubkey, None).await;
}

/// Remove the states of users the local user no longer follows, at the start of the
/// node: a follow can end without `forget`, as when another device of the user unfollows.
pub(crate) async fn forget_unfollowed(state: &AppState) {
    let me = state.identity.read().await.master_pubkey.clone();
    if let Err(e) = state.storage.delete_follow_access_of_unfollowed(&me).await {
        log::warn!("[access] removing the states of unfollowed users: {e}");
    }
}

/// Send a follow request to a device of `pubkey` and return its answer.
async fn ask_to_follow(state: &AppState, pubkey: &Pubkey) -> Result<FollowResponse, AppError> {
    let node_ids = state.storage.get_peer_transport_node_ids(pubkey).await?;
    let mut last = AppError::Other("no device of the user is known".into());
    for node_id in node_ids.iter().take(MAX_NODE_IDS_TRIED) {
        let sent = crate::peer::send_follow_request(
            &state.endpoint(),
            &state.storage,
            &state.identity,
            EndpointId::from(node_id),
            pubkey,
        )
        .await;
        match sent {
            Ok(response) => return Ok(response),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Sync the content of `pubkey` as `sync_one_peer` does. If the local user follows
/// `pubkey` and their device does not serve the sync, ask to follow again (see the
/// module) and, after an approval, sync once more; the result of that sync is returned.
/// The `FollowAccess` of a followed user is updated from what was learned.
pub(crate) async fn sync_peer(
    state: &Arc<AppState>,
    pubkey: &Pubkey,
    label: &str,
    mirrors: &[EndpointId],
) -> Result<SyncOneResult, AppError> {
    let sync = async || {
        sync_one_peer(
            &state.endpoint(),
            &state.storage,
            &state.identity,
            pubkey,
            &state.host,
            label,
            mirrors,
        )
        .await
    };
    let result = sync().await;
    let me = state.identity.read().await.master_pubkey.clone();
    if !state.storage.is_following(&me, pubkey).await? {
        return result;
    }
    match result {
        Ok(result) => {
            set(state, pubkey, None).await;
            Ok(result)
        }
        Err(AppError::NotAuthorized) => {
            if !state.asked.start(pubkey) {
                // Asked a while ago: the state from that answer stands.
                if get(state, pubkey).await?.is_none() {
                    set(state, pubkey, Some(FollowAccess::Refused)).await;
                }
                return Err(AppError::NotAuthorized);
            }
            log::info!(
                "[access] {} does not serve this account; asking to follow again",
                short_id(pubkey)
            );
            let access = match ask_to_follow(state, pubkey).await {
                Ok(FollowResponse::Approved(_)) => {
                    let again = sync().await;
                    if !matches!(again, Err(AppError::NotAuthorized)) {
                        if again.is_ok() {
                            set(state, pubkey, None).await;
                        }
                        return again;
                    }
                    FollowAccess::NotFollowedBack
                }
                Ok(FollowResponse::Pending) => FollowAccess::Pending,
                Ok(FollowResponse::Denied) => FollowAccess::Denied,
                Err(e) => {
                    log::info!(
                        "[access] follow request to {} failed: {e}",
                        short_id(pubkey)
                    );
                    FollowAccess::Refused
                }
            };
            set(state, pubkey, Some(access)).await;
            Err(AppError::NotAuthorized)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::test_util::pk;

    #[test]
    fn requests_are_spaced_per_user() {
        let asked = Asked::default();
        let (a, b) = (pk("a"), pk("b"));
        assert!(asked.start(&a));
        assert!(!asked.start(&a));
        assert!(asked.start(&b));

        // An unfollowed user is forgotten with the time of the request.
        asked.forget(&a);
        assert!(asked.start(&a));

        // A request the user sent counts like one the node sent.
        asked.forget(&b);
        asked.mark(&b);
        assert!(!asked.start(&b));
    }

    #[test]
    fn every_state_is_read_back_from_its_stored_value() {
        for access in FollowAccess::ALL {
            assert_eq!(FollowAccess::from_stored(access.as_str()), Some(access));
        }
        assert_eq!(FollowAccess::from_stored("other"), None);
    }
}
