use std::time::Duration;

// Sync protocol
/// Rows per database query and upper bound of items per sync frame.
pub const BATCH_SIZE: usize = 200;
/// Time allowed to connect to one NodeId for a sync.
pub const SYNC_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Time allowed for one sync step that is not a frame: opening or accepting a stream,
/// writing the request, reading the summary, transferring the id list.
pub const SYNC_STEP_TIMEOUT: Duration = Duration::from_secs(20);
/// Upper bound of the run time of one `sync_one_peer` call, over all NodeIds it connects to.
pub const SYNC_PEER_TIMEOUT: Duration = Duration::from_secs(300);
/// A responder splits a `Posts` frame whose encoding is larger than this.
pub const SYNC_FRAME_TARGET_BYTES: usize = 512 * 1024;
/// Largest sync frame a requester accepts.
pub const SYNC_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// Largest sync summary a requester accepts.
pub const SYNC_MAX_SUMMARY_BYTES: usize = 64 * 1024;
/// Upper bounds of items a requester accepts in one sync, over all frames.
pub const SYNC_MAX_POSTS_PER_RUN: usize = 100_000;
pub const SYNC_MAX_INTERACTIONS_PER_RUN: usize = 100_000;
/// Number of newly stored posts `sync_one_peer` returns to its caller (the newest ones).
pub const SYNC_RETURNED_POSTS_MAX: usize = 200;
/// Tombstones per `Tombstones` frame sent by a responder.
pub const SYNC_TOMBSTONE_BATCH: usize = 1_000;
/// Sync requests served at the same time.
pub const SYNC_SERVER_CONCURRENCY: usize = 4;
/// Sync requests of one remote node served at the same time, so that one node, or one
/// that reads slowly, cannot hold every sync slot for `SYNC_SERVE_TIMEOUT`. A node's
/// further syncs wait their turn, up to `SYNC_SERVE_TIMEOUT`, within the node's connection
/// limit (`PEER_MAX_CONNECTIONS_PER_NODE`).
pub const SYNC_SERVER_CONCURRENCY_PER_NODE: usize = 1;
/// Time limit for serving one sync request. A requester stops after `SYNC_PEER_TIMEOUT`
/// too.
pub const SYNC_SERVE_TIMEOUT: Duration = SYNC_PEER_TIMEOUT;

// Peer protocol (accept side)
/// Connections on the peer ALPN handled at the same time.
pub const PEER_MAX_CONNECTIONS: usize = 64;
/// Connections of one remote node on the peer ALPN handled at the same time.
pub const PEER_MAX_CONNECTIONS_PER_NODE: usize = 8;
/// Time allowed for the remote to open the request stream.
pub const PEER_ACCEPT_STREAM_TIMEOUT: Duration = Duration::from_secs(10);
/// Time allowed to receive one request body.
pub const PEER_REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Time allowed to write one response.
pub const PEER_RESPONSE_WRITE_TIMEOUT: Duration = Duration::from_secs(15);
/// Time a handler waits for the remote to close the connection after the response.
pub const PEER_CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Application close code of a peer connection whose sync request is not served because
/// the requester is not an approved follower, or not a mutual of a Private user. It
/// tells the requester's node to ask to follow again (`access`). A blocked requester is
/// not told: its connection ends without this code.
pub const PEER_CLOSE_NOT_AUTHORIZED: u32 = 2;
/// Application close code of a peer connection whose push is refused because the
/// recipient does not follow the author (any more). The author's node then pushes to
/// that user no more for `PUSH_REFUSED_PAUSE`.
pub const PEER_CLOSE_NOT_FOLLOWING: u32 = 3;
/// Least time between two follow requests that a node sends to one user by itself, after
/// that user's device did not serve a sync (`access`).
pub const FOLLOW_AGAIN_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Request body limits per request type.
pub const PEER_MAX_SMALL_REQUEST_BYTES: usize = 2 * 1024;
/// A sync request carries the requester's device list.
pub const PEER_MAX_SYNC_REQUEST_BYTES: usize =
    protocol::MAX_ANNOUNCEMENT_LEN + PEER_MAX_SMALL_REQUEST_BYTES;
pub const PEER_MAX_FOLLOW_REQUEST_BYTES: usize = 64 * 1024;
pub const PEER_MAX_LINK_REQUEST_BYTES: usize = 1024;
pub const PEER_MAX_PUSH_BYTES: usize = 4 * 1024 * 1024;
pub const PEER_MAX_DEVICE_SYNC_REQUEST_BYTES: usize = protocol::MAX_ANNOUNCEMENT_LEN + 64;

// Peer protocol (connect side)
/// Time allowed for one identity, follow-request or list exchange (connect, request, response).
pub const PEER_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Number of cached NodeIds of one user that a sync, push, list fetch or follow request
/// connects to.
pub const MAX_NODE_IDS_TRIED: usize = 4;
/// Upper bound of the mirrors `sync_one_peer` connects to after the author's devices.
pub const MAX_MIRRORS_TRIED: usize = 3;
/// Upper bound of the run time of one sync from a mirror.
pub const MIRROR_SYNC_TIMEOUT: Duration = Duration::from_secs(60);
/// A node serves another author's posts as a mirror only if a device of the author sent
/// a Public profile in a sync summary within this time.
pub const MIRROR_PUBLIC_CONFIRMATION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Entries stored per fetched follow or follower list.
pub const MAX_REMOTE_LIST_ENTRIES: usize = 5_000;
/// Largest list response a requester accepts.
pub const PEER_MAX_LIST_RESPONSE_BYTES: usize = 1_000_000;

// Push
pub const PUSH_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const PUSH_ACK_TIMEOUT: Duration = Duration::from_secs(10);
/// Push connections open at the same time, over all pending pushes.
pub const PUSH_CONCURRENCY: usize = 8;
/// How long a user whose device refused a push because they do not follow the local user
/// (`PEER_CLOSE_NOT_FOLLOWING`) receives no pushes. Should they follow again, they get the
/// content by sync meanwhile.
pub const PUSH_REFUSED_PAUSE: Duration = Duration::from_secs(6 * 60 * 60);
/// How long a user none of whose devices answered a push receives no pushes, doubling
/// with each further push they leave unanswered up to `PUSH_UNANSWERED_PAUSE_MAX`. An
/// acknowledged push, or a connection from one of their devices, ends the pause; they get
/// the content by sync meanwhile.
pub const PUSH_UNANSWERED_PAUSE: Duration = Duration::from_secs(5 * 60);
/// The longest pause of pushes to a user whose devices do not answer.
pub const PUSH_UNANSWERED_PAUSE_MAX: Duration = Duration::from_secs(60 * 60);
/// Signed deletions accepted in one `PushMessage`.
pub const MAX_PUSH_TOMBSTONES: usize = 200;

// Follow requests
pub const FOLLOW_REQUEST_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1000; // 30 days
/// How long the draft of a reply or a quote is kept after it was last written to.
pub const DRAFT_RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1000; // 30 days
/// Pending follow requests stored at the same time.
pub const MAX_PENDING_FOLLOW_REQUESTS: u64 = 500;

// Peer sync task
pub const RELAY_CHECK_INTERVAL: Duration = Duration::from_secs(1);
pub const RELAY_WAIT_ATTEMPTS: u32 = 10;
pub const PEER_READY_DELAY: Duration = Duration::from_secs(5);
pub const SYNC_CONCURRENCY: usize = 4;
pub const DRIP_IDLE_INTERVAL: Duration = Duration::from_secs(300); // 5 min
pub const DRIP_ACTIVE_INTERVAL: Duration = Duration::from_secs(60); // 1 min after activity

// Device sync task
pub const DEVICE_SYNC_INITIAL_DELAY: Duration = Duration::from_secs(15);
pub const DEVICE_SYNC_INTERVAL: Duration = Duration::from_secs(300); // 5 min
pub const SERVER_PROFILE_SYNC_INITIAL_DELAY: Duration = Duration::from_secs(60);
pub const SERVER_PROFILE_SYNC_INTERVAL: Duration = Duration::from_secs(600);
/// A registered server that accepted no profile within this time receives it again. A
/// server deactivates a registration without a signed request or completed sync for its
/// `registration_expiry_days` (30 by default).
pub const SERVER_PROFILE_REFRESH: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Cached device lists of unrelated users older than this are deleted at startup.
pub const PEER_ANNOUNCEMENT_RETENTION_MS: u64 = 90 * 24 * 60 * 60 * 1000;
/// Time the content of a user the local user does not follow, synced by a profile view,
/// is kept. Deleted at startup.
pub const VIEWED_AUTHOR_RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;

// DM outbox
pub const OUTBOX_FLUSH_INTERVAL: Duration = Duration::from_secs(60);
/// Delay between the first and the second delivery attempt of a queued message.
/// The delay doubles after each further failed attempt.
pub const OUTBOX_RETRY_BASE: Duration = Duration::from_secs(30);
/// Upper bound of the delay between two delivery attempts.
pub const OUTBOX_RETRY_MAX: Duration = Duration::from_secs(15 * 60);
/// A queued message older than this is given up without further attempts: its outbox
/// entry is removed and the message marked failed (`api::retry_dm` queues it again).
pub const OUTBOX_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Maximum number of queued messages one flush pass attempts.
pub const OUTBOX_PASS_LIMIT: u32 = 200;
/// Peers whose queued messages one flush pass sends at the same time.
pub const OUTBOX_PEER_CONCURRENCY: usize = 8;
/// Time allowed for one delivery of a DM payload to the devices of the recipient: connect,
/// write and acknowledgement for each device.
pub const DM_SEND_TIMEOUT: Duration = Duration::from_secs(60);
/// Time `send_dm` waits for the first delivery attempt before it returns
/// `delivered: false`. The attempt continues after that.
pub const DM_SEND_WAIT: Duration = Duration::from_secs(10);
/// Time added to `DM_SEND_TIMEOUT` before the flush loop may select a new outbox entry,
/// so the first attempt has recorded its result by then.
pub const OUTBOX_FIRST_ATTEMPT_MARGIN: Duration = Duration::from_secs(15);

// Gossip
/// Bytes of a gossip frame reserved for the iroh-gossip header; a payload larger than
/// `protocol::GOSSIP_MAX_MESSAGE_SIZE - GOSSIP_FRAME_OVERHEAD` is not broadcast.
pub const GOSSIP_FRAME_OVERHEAD: usize = 1024;
/// Interval at which a subscription without neighbors calls `join_peers` again.
pub const GOSSIP_REJOIN_INTERVAL: Duration = Duration::from_secs(30);
/// First and largest delay before a failed subscription is attempted again.
pub const GOSSIP_RECONNECT_BASE_DELAY: Duration = Duration::from_secs(5);
pub const GOSSIP_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(300);

// Network health (gossip)
pub const HEALTH_TICK_INTERVAL: Duration = Duration::from_secs(5);
pub const WAKE_THRESHOLD: Duration = Duration::from_secs(15);

// Android network
#[cfg(target_os = "android")]
pub const ANDROID_NET_INTERVAL: Duration = Duration::from_secs(30);

// Storage query defaults
pub const DEFAULT_FEED_LIMIT: usize = 20;
pub const DEFAULT_NOTIFICATION_LIMIT: usize = 30;
pub const DEFAULT_DM_LIMIT: usize = 50;
pub const DEFAULT_REPLY_LIMIT: u32 = 50;
