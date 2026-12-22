//! The text of posts the user began and has not sent, kept on this device until the post
//! is sent or the text removed, so that closing the app does not lose it.

use crate::constants::DRAFT_RETENTION_MS;
use crate::error::CmdResult;
use crate::state::AppState;
use protocol::validation::MAX_POST_CONTENT_LEN;
use protocol::{Id, now_millis};
use std::sync::Arc;

/// Most bytes of a draft: more than a post may have, so that text over the limit is kept
/// while the user shortens it.
pub const MAX_DRAFT_LEN: usize = 4 * MAX_POST_CONTENT_LEN;

/// What a draft is the text of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Draft {
    /// A new post.
    Post,
    /// A reply to the post with this id.
    Reply(Id),
    /// A quote of the post with this id.
    Quote(Id),
}

impl Draft {
    /// The key of the draft's row.
    fn key(&self) -> String {
        match self {
            Draft::Post => POST_KEY.to_string(),
            Draft::Reply(id) => format!("reply:{id}"),
            Draft::Quote(id) => format!("quote:{id}"),
        }
    }
}

const POST_KEY: &str = "post";

/// The stored text of `draft`, if any.
pub async fn get_draft(state: &Arc<AppState>, draft: Draft) -> CmdResult<Option<String>> {
    state.storage.get_draft(&draft.key()).await
}

/// Store `content` as the text of `draft`. Text that is empty or only whitespace removes
/// the draft.
pub async fn save_draft(state: &Arc<AppState>, draft: Draft, content: String) -> CmdResult<()> {
    if content.trim().is_empty() {
        return state.storage.delete_draft(&draft.key()).await;
    }
    if content.len() > MAX_DRAFT_LEN {
        return Err("the draft is too long to keep".into());
    }
    state
        .storage
        .set_draft(&draft.key(), &content, now_millis())
        .await
}

/// Delete the drafts of replies and quotes not written to for `DRAFT_RETENTION_MS`, at
/// the start of the node: the user reaches such a draft only by replying to or quoting
/// the same post again. The draft of a new post stays, as the composer shows it.
pub(crate) async fn delete_old_drafts(state: &AppState) {
    let cutoff = now_millis().saturating_sub(DRAFT_RETENTION_MS);
    match state.storage.delete_drafts_before(cutoff, POST_KEY).await {
        Ok(0) => {}
        Ok(deleted) => log::info!("[drafts] deleted {deleted} old drafts"),
        Err(e) => log::warn!("[drafts] deleting old drafts: {e}"),
    }
}
