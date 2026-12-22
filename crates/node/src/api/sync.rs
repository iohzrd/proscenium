use crate::error::CmdResult;
use crate::state::{AppState, SyncCommand};
use crate::types::{SyncPostsResult, SyncStatus};
use protocol::{Pubkey, now_millis, short_id};
use std::sync::Arc;

/// Sync the content of `pubkey` now. Returns the newest newly stored posts (at most
/// `SYNC_RETURNED_POSTS_MAX`, newest first) and the post count the author's device
/// reported (`None` if a mirror answered). The error is `AppError::NotAuthorized` if the
/// user's device does not serve the local user; for a followed user the node then asked
/// to follow again (`get_follow_access`).
///
/// For a user the local user does not follow, only the newest `MAX_VIEWED_AUTHOR_ITEMS`
/// posts and interactions are kept, and the content of at most `MAX_VIEWED_AUTHORS` such
/// users: the content of the user synced longest ago is deleted. The user is recorded
/// before the sync and trimmed after it, also after a failed sync, so content of an
/// interrupted sync is trimmed at the next start. Once trimmed, a sync requests only
/// content from the oldest kept on (`Storage::viewed_author_since`), so viewing the
/// profile again does not download the trimmed content again.
pub async fn sync_posts(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<SyncPostsResult> {
    let me = state.identity.read().await.master_pubkey.clone();
    let viewed = pubkey != me && !state.storage.is_following(&me, &pubkey).await?;
    if viewed {
        for author in state
            .storage
            .record_viewed_author(&pubkey, now_millis())
            .await?
        {
            let deleted = state
                .storage
                .delete_content_unless_kept(&me, &author)
                .await?;
            log::info!(
                "[sync] deleted {deleted} posts of {}, viewed longest ago",
                short_id(&author)
            );
        }
    }

    // Mirrors serve only authors they follow; the local user's neighbors on the topic of
    // a user it does not follow are not tracked.
    let mirrors = if viewed {
        Vec::new()
    } else {
        state.gossip().feed_neighbors(&pubkey)
    };
    let result = crate::access::sync_peer(state, &pubkey, "sync", &mirrors).await;
    // A failed sync can have stored content before it failed.
    if viewed {
        state.storage.trim_author_content(&pubkey).await?;
    }
    let result = result?;

    Ok(SyncPostsResult {
        posts: result.posts,
        remote_total: result.remote_post_count,
    })
}

pub async fn get_sync_status(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<SyncStatus> {
    let local_count = state.storage.count_posts_by_author(&pubkey).await?;
    Ok(SyncStatus { local_count })
}

/// Ask the peer sync task to sync every followed user. Fails if its queue is full.
pub async fn sync_all_peers(state: &Arc<AppState>) -> CmdResult<()> {
    state
        .sync_tx()
        .try_send(SyncCommand::SyncAll)
        .map_err(|_| "sync task unavailable or busy")?;
    Ok(())
}
