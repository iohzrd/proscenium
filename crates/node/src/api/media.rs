//! The retention of downloaded media and its cleanup (`media_cleanup`).

use crate::error::CmdResult;
use crate::media_cleanup;
use crate::state::AppState;
use std::sync::Arc;

pub use crate::media_cleanup::{MIN_RETENTION_DAYS, MediaCleanupReport, MediaUsage};

/// Days a downloaded blob is kept before a cleanup removes it; `None`, the default, keeps
/// it forever.
pub async fn get_media_retention_days(state: &Arc<AppState>) -> CmdResult<Option<u32>> {
    media_cleanup::retention_days(&state.storage).await
}

/// Keep downloaded blobs for `days`, at least `MIN_RETENTION_DAYS`, or forever (`None`).
/// The next cleanup applies it.
pub async fn set_media_retention_days(state: &Arc<AppState>, days: Option<u32>) -> CmdResult<()> {
    media_cleanup::set_retention_days(&state.storage, days).await
}

/// Remove the downloaded blobs older than the retention now, and return what was removed.
/// The media of the user's own posts, of bookmarked posts and the user's avatar are kept.
pub async fn clean_up_media(state: &Arc<AppState>) -> CmdResult<MediaCleanupReport> {
    state.media_cleanup().clean().await
}

/// The blobs stored on this device and their bytes.
pub async fn get_media_usage(state: &Arc<AppState>) -> CmdResult<MediaUsage> {
    media_cleanup::usage(&state.blob_store()).await
}
