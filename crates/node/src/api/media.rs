//! The retention of downloaded media and its cleanup (`media_cleanup`), and whose
//! pictures are downloaded without the user asking.

use super::blobs::parse_ticket;
use crate::error::CmdResult;
use crate::media_cleanup;
use crate::preferences::MEDIA_AUTO_LOAD;
use crate::state::AppState;
use protocol::Pubkey;
use std::collections::HashMap;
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

/// Whose pictures and video posters are downloaded without the user asking. Downloading
/// one connects this device to a device of its author, which learns this device's address
/// and that the post was shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaAutoLoad {
    /// Everyone's.
    #[default]
    Always,
    /// Those of the users the user follows.
    Follows,
    /// Nobody's.
    Never,
}

impl MediaAutoLoad {
    pub const ALL: [Self; 3] = [Self::Always, Self::Follows, Self::Never];

    /// The value stored under `MEDIA_AUTO_LOAD`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Follows => "follows",
            Self::Never => "never",
        }
    }

    fn from_stored(value: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|choice| Some(choice.as_str()) == value)
            .unwrap_or_default()
    }
}

pub async fn get_media_auto_load(state: &Arc<AppState>) -> CmdResult<MediaAutoLoad> {
    let stored = state.storage.get_preference(MEDIA_AUTO_LOAD).await?;
    Ok(MediaAutoLoad::from_stored(stored.as_deref()))
}

pub async fn set_media_auto_load(state: &Arc<AppState>, choice: MediaAutoLoad) -> CmdResult<()> {
    state
        .storage
        .set_preference(MEDIA_AUTO_LOAD, choice.as_str())
        .await
}

/// For each of `pictures`, the author who attached it and its blob's ticket: whether it
/// is loaded without the user asking. One that this device stores is, as loading it
/// connects to nobody, and so are the user's own; the others by `get_media_auto_load`.
pub async fn media_auto_loaded(
    state: &Arc<AppState>,
    pictures: Vec<(Pubkey, String)>,
) -> CmdResult<Vec<bool>> {
    let own = state.identity.read().await.master_pubkey.clone();
    let choice = get_media_auto_load(state).await?;
    let mut followed: HashMap<Pubkey, bool> = HashMap::new();
    let mut loaded = Vec::with_capacity(pictures.len());
    for (author, ticket) in pictures {
        let allowed = author == own
            || match choice {
                MediaAutoLoad::Always => true,
                MediaAutoLoad::Never => false,
                MediaAutoLoad::Follows => match followed.get(&author) {
                    Some(followed) => *followed,
                    None => {
                        let follows = state.storage.is_following(&own, &author).await?;
                        followed.insert(author, follows);
                        follows
                    }
                },
            };
        let stored = match parse_ticket(&ticket) {
            Ok(ticket) if !allowed => state
                .blob_store()
                .blobs()
                .has(ticket.hash())
                .await
                .unwrap_or(false),
            _ => false,
        };
        loaded.push(allowed || stored);
    }
    Ok(loaded)
}
