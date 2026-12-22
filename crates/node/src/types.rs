//! Values the node's `api` returns and its `host::AppEvent`s carry. Formats that travel
//! between nodes or to a discovery server are in `protocol`.

use protocol::{Id, Post, Pubkey, StageRole};

/// The state of a call, as `CallEvent` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    /// Outgoing call ringing (waiting for answer).
    Ringing,
    /// Incoming call offer received.
    Incoming,
    /// Call is active (audio flowing).
    Active,
    /// Call ended normally.
    Ended,
    /// Call failed (peer unreachable, timeout, etc.).
    Failed,
}

/// A change of the state of a call.
#[derive(Debug, Clone)]
pub struct CallEvent {
    pub call_id: Id,
    pub peer_pubkey: Pubkey,
    pub state: CallState,
}

/// A direct message conversation, as the conversation list shows it.
#[derive(Debug, Clone)]
pub struct ConversationMeta {
    pub peer_pubkey: Pubkey,
    pub last_message_at: u64,
    pub last_message_preview: String,
    pub unread_count: u32,
}

/// Interaction counts of a post, and whether the local user liked or reposted it.
#[derive(Debug, Clone)]
pub struct PostCounts {
    pub likes: u32,
    pub replies: u32,
    pub reposts: u32,
    pub liked_by_me: bool,
    pub reposted_by_me: bool,
}

/// What a post card shows of a post besides the post: `api::get_engagement`.
#[derive(Debug, Clone)]
pub struct PostEngagement {
    pub id: Id,
    pub counts: PostCounts,
    pub bookmarked: bool,
    /// The post is kept after its author deleted it (`api::is_post_deleted`).
    pub deleted: bool,
}

/// A stored notification.
#[derive(Debug, Clone)]
pub struct Notification {
    pub id: Id,
    pub kind: String,
    pub actor: Pubkey,
    pub target_post_id: Option<Id>,
    pub post_id: Option<Id>,
    pub timestamp: u64,
    pub read: bool,
}

/// A discovery server the user added.
#[derive(Debug, Clone)]
pub struct ServerEntry {
    pub url: String,
    pub name: String,
    pub description: String,
    pub node_id: Pubkey,
    pub registered_at: Option<i64>,
    pub visibility: String,
    pub added_at: i64,
}

/// The result of `api::sync_posts`.
#[derive(Debug, Clone)]
pub struct SyncPostsResult {
    pub posts: Vec<Post>,
    /// Post count the author's device reported; `None` if a mirror answered.
    pub remote_total: Option<u64>,
}

/// The result of `api::get_sync_status`.
#[derive(Debug, Clone)]
pub struct SyncStatus {
    pub local_count: u64,
}

/// The result of `api::get_node_status`.
#[derive(Debug, Clone)]
pub struct NodeStatus {
    pub node_id: Pubkey,
    pub has_relay: bool,
    pub relay_url: Option<String>,
    pub follow_count: usize,
    pub follower_count: usize,
}

/// A participant of the stage the local user is in.
#[derive(Debug, Clone)]
pub struct StageParticipant {
    /// Master pubkey.
    pub pubkey: Pubkey,
    pub role: StageRole,
    pub hand_raised: bool,
    pub self_muted: bool,
    /// True if the host discards this speaker's audio.
    pub host_muted: bool,
}

/// The stage the local user is in, sent on join and after a change.
/// `host_pubkey` and `my_pubkey` are master pubkeys.
#[derive(Debug, Clone)]
pub struct StageState {
    pub stage_id: Id,
    pub title: String,
    pub host_pubkey: Pubkey,
    pub my_pubkey: Pubkey,
    pub my_role: StageRole,
    pub participants: Vec<StageParticipant>,
    pub started_at: u64,
    /// Invite ticket string. Only populated for the host; `None` for joiners.
    pub ticket: Option<String>,
    /// Local microphone mute flag.
    pub self_muted: bool,
    /// Local raised-hand flag.
    pub hand_raised: bool,
    /// This node relays the mixed stream to listeners the host has no room for.
    pub relaying: bool,
}

/// A change in the stage the local user is in. Every `pubkey` is a master pubkey.
#[derive(Debug, Clone)]
pub enum StageEvent {
    /// Full state snapshot (on join or after a role change).
    StateSnapshot(StageState),
    /// A participant joined.
    ParticipantJoined { pubkey: Pubkey, role: StageRole },
    /// A participant left.
    ParticipantLeft { pubkey: Pubkey },
    /// A participant's role changed.
    RoleChanged { pubkey: Pubkey, role: StageRole },
    /// A participant's mute state changed.
    MuteChanged {
        pubkey: Pubkey,
        self_muted: bool,
        host_muted: bool,
    },
    /// Hand raised.
    HandRaised { pubkey: Pubkey },
    /// Hand lowered.
    HandLowered { pubkey: Pubkey },
    /// An incoming text reaction.
    Reaction { pubkey: Pubkey, emoji: String },
    /// An incoming chat message.
    Chat { pubkey: Pubkey, text: String },
    /// The room ended.
    Ended { stage_id: Id },
    /// We were kicked or banned from the room.
    Kicked,
    /// Stream authentication failed (relay may be tampering with audio).
    /// `source` is the transport NodeId of the node we were receiving from.
    AuthFailed { source: String, reason: String },
    /// The local user is a speaker but the microphone could not be opened. The speaker
    /// connection stays open and plays the other speakers; nothing is sent.
    MicrophoneUnavailable { reason: String },
}

/// Which stored posts a search reads (`api::search_posts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostScope {
    /// Every stored post.
    All,
    /// The posts of one user.
    Author(Pubkey),
    /// The posts the user bookmarked.
    Bookmarked,
}
