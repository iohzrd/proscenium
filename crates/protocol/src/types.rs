use crate::ids::{BlobHash, Id, Pubkey, Signature};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    #[default]
    Public,
    Listed,
    Private,
}

impl std::fmt::Display for Visibility {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Visibility::Public => write!(f, "public"),
            Visibility::Listed => write!(f, "listed"),
            Visibility::Private => write!(f, "private"),
        }
    }
}

impl std::str::FromStr for Visibility {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "public" => Ok(Visibility::Public),
            "listed" => Ok(Visibility::Listed),
            "private" => Ok(Visibility::Private),
            other => Err(format!("unknown visibility: {other}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub display_name: String,
    pub bio: String,
    pub avatar_hash: Option<BlobHash>,
    pub avatar_ticket: Option<String>,
    pub visibility: Visibility,
    /// When the owner last changed this profile (Unix ms). Covered by the signature.
    /// A stored profile is replaced only by one with a greater or equal value.
    pub updated_at: u64,
    pub signature: Signature,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaAttachment {
    pub hash: BlobHash,
    pub ticket: String,
    pub mime_type: String,
    pub filename: String,
    pub size: u64,
    /// A picture that stands for a video until it plays; only a video has one.
    pub poster: Option<Poster>,
}

/// A frame of a video, as a JPEG blob of its own, made by the sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Poster {
    pub hash: BlobHash,
    pub ticket: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Post {
    pub id: Id,
    pub author: Pubkey,
    pub content: String,
    pub timestamp: u64,
    pub media: Vec<MediaAttachment>,
    pub reply_to: Option<Id>,
    pub reply_to_author: Option<Pubkey>,
    pub quote_of: Option<Id>,
    pub quote_of_author: Option<Pubkey>,
    pub signature: Signature,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Interaction {
    pub id: Id,
    pub author: Pubkey,
    pub kind: InteractionKind,
    pub target_post_id: Id,
    pub target_author: Pubkey,
    pub timestamp: u64,
    pub signature: Signature,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum InteractionKind {
    Like,
}

/// A device in a linked devices announcement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceEntry {
    /// The device's iroh transport NodeId.
    pub node_id: Pubkey,
    /// Human-readable device name.
    pub device_name: String,
    /// When this device was added (Unix timestamp ms).
    pub added_at: u64,
}

/// A relationship in the social graph. Represents either a follow or follower
/// depending on query direction. All fields are present; unused ones default to 0/false.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SocialGraphEntry {
    pub pubkey: Pubkey,
    pub followed_at: u64,
    pub first_seen: u64,
    pub last_seen: u64,
    pub is_online: bool,
}

/// Encoded in the QR code displayed by the existing device during linking.
#[derive(Clone, Serialize, Deserialize)]
pub struct LinkQrPayload {
    /// Existing device's iroh NodeId (for QUIC connection).
    pub node_id: Pubkey,
    /// One-time secret for the Noise PSK (32 bytes, URL-safe base64 without padding).
    pub secret: String,
    /// Existing device's relay URL for connection (if available).
    pub relay_url: Option<String>,
    /// Unix ms after which the existing device rejects this payload.
    pub expires_at: u64,
}

impl std::fmt::Debug for LinkQrPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkQrPayload")
            .field("node_id", &self.node_id)
            .field("relay_url", &self.relay_url)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Data sent from the existing device to the new device during linking.
#[derive(Clone, Serialize, Deserialize)]
pub struct LinkBundleData {
    /// The master secret key (32 bytes, standard base64).
    pub master_secret_key: String,
    /// The existing device's signed device list. Does not contain the new device.
    pub announcement: crate::messages::LinkedDevicesAnnouncement,
    /// The user's signed profile.
    pub profile: Option<Profile>,
    /// Follow rows, including removed ones.
    pub follows: Vec<FollowEntry>,
    /// Mute and block rows, including removed ones.
    pub moderation: Vec<ModerationEntry>,
    /// Bookmark rows, including removed ones.
    pub bookmarks: Vec<BookmarkEntry>,
    /// Follow requests of other users with their state.
    pub follow_requests: Vec<FollowRequestEntry>,
    /// Signed device announcements of followed users. Each carries the user's transport
    /// NodeIds, which sync, gossip subscription and DMs require.
    pub peer_announcements: Vec<crate::messages::LinkedDevicesAnnouncement>,
}

impl std::fmt::Debug for LinkBundleData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkBundleData")
            .field("devices", &self.announcement.devices.len())
            .field("follows", &self.follows.len())
            .field("moderation", &self.moderation.len())
            .field("bookmarks", &self.bookmarks.len())
            .field("peer_announcements", &self.peer_announcements.len())
            .finish_non_exhaustive()
    }
}

/// Follow entry with LWW state for device sync.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FollowEntry {
    pub pubkey: Pubkey,
    pub followed_at: u64,
    /// `"active"` or `"removed"`.
    pub state: String,
    pub last_changed_at: u64,
}

/// Moderation entry (mute or block) with LWW state for device sync.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModerationEntry {
    pub pubkey: Pubkey,
    /// `"mute"` or `"block"`.
    pub kind: String,
    pub created_at: u64,
    /// `"active"` or `"removed"`.
    pub state: String,
    pub last_changed_at: u64,
}

/// Bookmark entry with LWW state for device sync.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarkEntry {
    pub post_id: Id,
    pub created_at: u64,
    /// `"active"` or `"removed"`.
    pub state: String,
    pub last_changed_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FollowRequestEntry {
    pub pubkey: Pubkey,
    pub timestamp: u64,
    pub status: String,
    pub created_at: u64,
    pub expires_at: u64,
    /// When the request was approved or denied (Unix ms); 0 while pending.
    pub decided_at: u64,
}

/// The deletion of a conversation on one of the user's devices: the messages of the
/// conversation with `peer` up to `through` (Unix ms, inclusive) are deleted, and are not
/// stored again from another device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmDeletion {
    pub peer: Pubkey,
    pub through: u64,
}

/// Summary of one device's state, exchanged at the start of a device sync.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSyncVector {
    /// Hex SHA-256 over the sender's follow, moderation and bookmark rows
    /// (key, state, `last_changed_at`). Equal digests mean equal rows.
    pub lww_digest: [u8; 32],
    /// Ids of the sender's newest direct messages, at most `MAX_DEVICE_SYNC_DM_IDS`.
    pub dm_ids: Vec<Id>,
    /// Ids of the sender's newest deletions of own interactions, at most
    /// `MAX_SYNC_TOMBSTONES`.
    pub interaction_tombstone_ids: Vec<Id>,
}

/// Number of direct message ids a `DeviceSyncVector` lists.
pub const MAX_DEVICE_SYNC_DM_IDS: usize = 50_000;
