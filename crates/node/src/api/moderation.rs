use crate::error::CmdResult;
use crate::host::AppEvent;
use crate::state::AppState;
use protocol::{Id, Pubkey};
use std::sync::Arc;

pub async fn toggle_bookmark(state: &Arc<AppState>, post_id: Id) -> CmdResult<bool> {
    let toggled = state.storage.toggle_bookmark(&post_id).await?;
    Ok(toggled)
}

pub async fn is_bookmarked(state: &Arc<AppState>, post_id: Id) -> CmdResult<bool> {
    let bookmarked = state.storage.is_bookmarked(&post_id).await?;
    Ok(bookmarked)
}

pub async fn mute_user(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    if pubkey == state.identity.read().await.master_pubkey {
        return Err("cannot mute yourself".into());
    }
    state.storage.mute_user(&pubkey).await?;
    Ok(())
}

pub async fn unmute_user(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    state.storage.unmute_user(&pubkey).await?;
    Ok(())
}

pub async fn is_muted(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<bool> {
    let muted = state.storage.is_muted(&pubkey).await?;
    Ok(muted)
}

pub async fn get_muted_pubkeys(state: &Arc<AppState>) -> CmdResult<Vec<Pubkey>> {
    let pubkeys = state.storage.get_muted_pubkeys().await?;
    Ok(pubkeys)
}

/// Block a user. If the local user follows them, the follow is removed and the gossip
/// subscription to their feed is closed. What this device stores of them is hidden and
/// kept; `delete_blocked_user_content` deletes it.
pub async fn block_user(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    let my_id = state.identity.read().await.master_pubkey.clone();
    if pubkey == my_id {
        return Err("cannot block yourself".into());
    }
    // Before the unfollow: a sync that ends between the two would otherwise delete the
    // user's content, as that of a user no longer followed.
    state.storage.block_user(&pubkey).await?;
    let is_following = state.storage.is_following(&my_id, &pubkey).await?;
    if is_following {
        state.storage.unfollow(&my_id, &pubkey).await?;
        state.gossip().unfollow_user(&pubkey).await;
        crate::access::forget(state, &pubkey).await;
    }
    // A blocked user loses an approval as follower, so it no longer receives Listed or
    // Private content after an unblock either, until it is approved again. The denial
    // ends with the unblock, so that it can request again then.
    let now = protocol::now_millis();
    state
        .storage
        .revoke_follower(
            &my_id,
            &pubkey,
            now,
            now.saturating_add(crate::constants::FOLLOW_REQUEST_TTL_MS),
        )
        .await?;
    Ok(())
}

/// Delete from this device what it stores of the blocked user `pubkey`: their posts with
/// the notifications about them, their interactions, the media of those posts and their
/// avatar, and the conversation with them as `delete_conversation` does. Media that
/// something else stored uses is kept; the media cleanup removes the rest within
/// seconds. Returns the number of posts deleted.
///
/// The user must be blocked: the posts of a followed user come back with the next sync.
/// The block and the deletion of the conversation reach the user's other devices, the
/// deletion of the posts does not. After an unblock, the posts are fetched again once
/// the user is followed.
pub async fn delete_blocked_user_content(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<u64> {
    if !state.storage.is_blocked(&pubkey).await? {
        return Err("only the content of a blocked user can be deleted".into());
    }
    let deleted = state.storage.delete_blocked_user_content(&pubkey).await?;
    super::delete_conversation(state, pubkey).await?;
    log::info!("[moderation] deleted {deleted} posts of a blocked user");
    // The counts of posts the user interacted with change too.
    state.host.emit(AppEvent::FeedUpdated);
    Ok(deleted)
}

pub async fn unblock_user(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    state.storage.unblock_user(&pubkey).await?;
    Ok(())
}

pub async fn is_blocked(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<bool> {
    let blocked = state.storage.is_blocked(&pubkey).await?;
    Ok(blocked)
}

pub async fn get_blocked_pubkeys(state: &Arc<AppState>) -> CmdResult<Vec<Pubkey>> {
    let pubkeys = state.storage.get_blocked_pubkeys().await?;
    Ok(pubkeys)
}
