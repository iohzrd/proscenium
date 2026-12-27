use crate::storage::Cursor;
use protocol::Id;
mod blobs;
mod calls;
mod devices;
mod dm;
mod drafts;
mod follow_requests;
mod identity;
mod interactions;
mod media;
mod moderation;
mod notifications;
mod posts;
mod preferences;
mod profile;
pub(crate) mod servers;
mod social;
mod stage;
pub(crate) mod sync;
mod updates;

pub use blobs::*;
pub use calls::*;
pub use devices::*;
pub use dm::*;
pub(crate) use drafts::delete_old_drafts;
pub use drafts::{Draft, MAX_DRAFT_LEN, get_draft, save_draft};
pub use follow_requests::*;
pub use identity::*;
pub use interactions::*;
pub use media::*;
pub use moderation::*;
pub use notifications::*;
pub use posts::*;
pub use preferences::*;
pub use profile::*;
pub use servers::*;
pub use social::*;
pub use stage::*;
pub use sync::{get_sync_status, sync_all_peers, sync_posts};
pub use updates::*;

pub use crate::audio::AudioDevice;
pub use crate::audio::android::CommAudioDevice;

/// Storage cursor from the timestamp and id of the last row of the previous page.
/// Without `id` the page starts at the next timestamp.
pub(crate) fn page_cursor(timestamp: Option<u64>, id: &Option<Id>) -> Option<Cursor<'_>> {
    timestamp.map(|timestamp| (timestamp, id.as_ref()))
}
