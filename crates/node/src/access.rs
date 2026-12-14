//! What the node does when the device of a followed user does not serve a sync
//! (`AppError::NotAuthorized`), and what it knows about why.
//!
//! A Listed user serves approved followers and a Private user serves mutuals. The local
//! user can stop being one without doing anything: the followee blocked and unblocked
//! them, unfollowed them, or has not answered the follow request yet. The node then asks
//! to follow again by itself, at most once per `FOLLOW_AGAIN_INTERVAL` and user, and
//! keeps the answer as the followee's `FollowAccess`, which the profile page shows. If
//! the answer is an approval, the content is synced again at once.
//!
//! The states are kept in memory: after a start, the first sync of each followee finds
//! them again.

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

#[derive(Default)]
struct Entry {
    access: Option<FollowAccess>,
    /// When the node last sent a follow request to the user by itself.
    asked_at: Option<Instant>,
}

/// The `FollowAccess` of each followed user whose device did not serve the local user.
#[derive(Default)]
pub(crate) struct AccessBook(Mutex<HashMap<Pubkey, Entry>>);

impl AccessBook {
    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<Pubkey, Entry>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn get(&self, pubkey: &Pubkey) -> Option<FollowAccess> {
        self.entries().get(pubkey).and_then(|entry| entry.access)
    }

    /// Store `access` for `pubkey`. Returns whether it changed.
    fn set(&self, pubkey: &Pubkey, access: Option<FollowAccess>) -> bool {
        let mut entries = self.entries();
        match access {
            None => entries
                .get_mut(pubkey)
                .is_some_and(|entry| entry.access.take().is_some()),
            Some(_) => {
                let entry = entries.entry(pubkey.clone()).or_default();
                std::mem::replace(&mut entry.access, access) != access
            }
        }
    }

    /// Whether a follow request may be sent to `pubkey` now; if so, it counts as sent.
    fn start_asking(&self, pubkey: &Pubkey) -> bool {
        let mut entries = self.entries();
        let entry = entries.entry(pubkey.clone()).or_default();
        let now = Instant::now();
        if entry
            .asked_at
            .is_some_and(|asked| now.duration_since(asked) < FOLLOW_AGAIN_INTERVAL)
        {
            return false;
        }
        entry.asked_at = Some(now);
        true
    }

    /// Forget `pubkey`, which is no longer followed. Returns whether it had a state.
    fn forget(&self, pubkey: &Pubkey) -> bool {
        self.entries()
            .remove(pubkey)
            .is_some_and(|entry| entry.access.is_some())
    }
}

/// Store the `FollowAccess` of `pubkey` and tell the app if it changed.
pub(crate) fn set(state: &AppState, pubkey: &Pubkey, access: Option<FollowAccess>) {
    if state.access.set(pubkey, access) {
        log::info!("[access] {} is now {access:?}", short_id(pubkey));
        state
            .host
            .emit(AppEvent::FollowAccessChanged(pubkey.clone()));
    }
}

/// Forget the state of `pubkey` after the local user unfollowed or blocked them.
pub(crate) fn forget(state: &AppState, pubkey: &Pubkey) {
    if state.access.forget(pubkey) {
        state
            .host
            .emit(AppEvent::FollowAccessChanged(pubkey.clone()));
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
            set(state, pubkey, None);
            Ok(result)
        }
        Err(AppError::NotAuthorized) => {
            if !state.access.start_asking(pubkey) {
                // Asked a while ago: the state from that answer stands.
                if state.access.get(pubkey).is_none() {
                    set(state, pubkey, Some(FollowAccess::Refused));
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
                            set(state, pubkey, None);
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
            set(state, pubkey, Some(access));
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
    fn states_are_kept_per_user_and_requests_are_spaced() {
        let book = AccessBook::default();
        let (a, b) = (pk("a"), pk("b"));
        assert_eq!(book.get(&a), None);
        assert!(!book.set(&a, None));
        assert!(book.set(&a, Some(FollowAccess::Pending)));
        assert!(!book.set(&a, Some(FollowAccess::Pending)));
        assert!(book.set(&a, Some(FollowAccess::Denied)));
        assert_eq!(book.get(&a), Some(FollowAccess::Denied));
        assert_eq!(book.get(&b), None);

        // One request per interval and user; clearing the state keeps the time.
        assert!(book.start_asking(&a));
        assert!(!book.start_asking(&a));
        assert!(book.start_asking(&b));
        assert!(book.set(&a, None));
        assert!(!book.start_asking(&a));

        // An unfollowed user is forgotten with the time of the request.
        assert!(book.set(&a, Some(FollowAccess::Refused)));
        assert!(book.forget(&a));
        assert!(!book.forget(&a));
        assert!(book.start_asking(&a));
    }
}
