-- The node's database. Every timestamp is in Unix milliseconds.

-- Identity and devices

-- Profiles of the local user and of other users.
CREATE TABLE profiles (
    pubkey TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    bio TEXT NOT NULL,
    avatar_hash TEXT,
    avatar_ticket TEXT,
    visibility TEXT NOT NULL DEFAULT 'public',
    signature TEXT NOT NULL DEFAULT '',
    -- Signed profile version. A stored profile is replaced only by an equal or newer one.
    updated_at INTEGER NOT NULL DEFAULT 0,
    -- Time a device of the profile's owner last sent it with Public visibility in a sync
    -- summary. A node serves another author's posts as a mirror only while this is recent.
    public_confirmed_at INTEGER NOT NULL DEFAULT 0
);

-- Devices of the local identity.
CREATE TABLE linked_devices (
    node_id TEXT PRIMARY KEY,
    device_name TEXT NOT NULL,
    is_self INTEGER NOT NULL DEFAULT 0,
    added_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL DEFAULT 0
);

-- NodeIds removed from the local identity. A removed NodeId is not stored as a device again.
CREATE TABLE removed_devices (
    node_id TEXT PRIMARY KEY NOT NULL,
    removed_at INTEGER NOT NULL
);
CREATE INDEX idx_removed_devices_time ON removed_devices(removed_at DESC);

-- NodeIds to which this device sent a link bundle, until their first device sync.
-- Device sync stores an unknown NodeId of the local identity only if it is listed here or
-- in the list of a stored device.
CREATE TABLE pending_link_devices (
    node_id TEXT PRIMARY KEY NOT NULL,
    linked_at INTEGER NOT NULL
);

-- The most recently stored signed device list of each other user.
CREATE TABLE peer_device_announcements (
    master_pubkey TEXT PRIMARY KEY,
    announcement_json TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 0,
    cached_at INTEGER NOT NULL
);

-- Transport NodeId -> master pubkey. One row per NodeId; the row is written from the
-- device list of the most recently stored announcement that contains the NodeId.
CREATE TABLE peer_transports (
    node_id TEXT PRIMARY KEY,
    master_pubkey TEXT NOT NULL
);
CREATE INDEX idx_peer_transports_master ON peer_transports(master_pubkey);

-- Social graph

-- Follows of the local user (follower = local user) and its followers (followee = local
-- user). Only local facts: rows written by a local follow or unfollow
-- (last_changed_at > 0) and follower rows written for a verified follower (last_seen > 0).
CREATE TABLE social_graph (
    follower TEXT NOT NULL,
    followee TEXT NOT NULL,
    followed_at INTEGER,
    state TEXT NOT NULL DEFAULT 'active',
    last_changed_at INTEGER NOT NULL DEFAULT 0,
    first_seen INTEGER,
    last_seen INTEGER,
    is_online INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (follower, followee)
);
CREATE INDEX idx_social_graph_followee ON social_graph(followee);

-- Follow requests received by the local user.
CREATE TABLE follow_requests (
    pubkey TEXT PRIMARY KEY,
    timestamp INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    -- When the request was approved or denied; 0 while pending.
    decided_at INTEGER NOT NULL DEFAULT 0
);

-- Mutes and blocks of the local user.
CREATE TABLE moderation (
    pubkey TEXT NOT NULL,
    kind TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'active',
    last_changed_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (pubkey, kind)
);

-- Follow and follower lists fetched from other users. `owner` is the user whose list the
-- row belongs to; `kind` is 'follows' or 'followers'. These rows are display data only and
-- are never read by an authorization check.
CREATE TABLE remote_social_graph (
    owner TEXT NOT NULL,
    kind TEXT NOT NULL,
    pubkey TEXT NOT NULL,
    followed_at INTEGER NOT NULL DEFAULT 0,
    first_seen INTEGER NOT NULL DEFAULT 0,
    last_seen INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (owner, kind, pubkey)
);

-- Cache freshness and visibility of other users' social lists.
CREATE TABLE remote_social_meta (
    pubkey TEXT PRIMARY KEY,
    follows_hidden INTEGER NOT NULL DEFAULT 0,
    followers_hidden INTEGER NOT NULL DEFAULT 0,
    follows_fetched_at INTEGER,
    followers_fetched_at INTEGER
);

-- Authors the local user does not follow whose content a profile view synced, and when.
CREATE TABLE viewed_authors (
    pubkey TEXT PRIMARY KEY NOT NULL,
    synced_at INTEGER NOT NULL
);
CREATE INDEX idx_viewed_authors_time ON viewed_authors(synced_at DESC);

-- Content
--
-- Keyset pagination orders by (timestamp, id).

CREATE TABLE posts (
    id TEXT NOT NULL,
    author TEXT NOT NULL,
    content TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    media_json TEXT NOT NULL DEFAULT '[]',
    reply_to TEXT,
    reply_to_author TEXT,
    quote_of TEXT,
    quote_of_author TEXT,
    signature TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (author, id)
);
CREATE INDEX idx_posts_id ON posts(id);
CREATE INDEX idx_posts_quote_of ON posts(quote_of);
CREATE INDEX idx_posts_timestamp_id ON posts(timestamp DESC, id DESC);
CREATE INDEX idx_posts_author_timestamp_id ON posts(author, timestamp DESC, id DESC);
CREATE INDEX idx_posts_reply_to_timestamp_id ON posts(reply_to, timestamp, id);

CREATE TABLE interactions (
    id TEXT NOT NULL,
    author TEXT NOT NULL,
    kind TEXT NOT NULL,
    target_post_id TEXT NOT NULL,
    target_author TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    signature TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (author, id)
);
CREATE INDEX idx_interactions_target ON interactions(target_post_id, kind);
CREATE UNIQUE INDEX idx_interactions_unique ON interactions(author, kind, target_post_id);
CREATE INDEX idx_interactions_author_timestamp_id ON interactions(author, timestamp, id);

-- Signed deletions of posts. A post whose (author, id) is listed here is not stored again.
-- `signature` is the output of sign_delete_post; the row is sent to followers by push and sync.
CREATE TABLE post_tombstones (
    author TEXT NOT NULL,
    id TEXT NOT NULL,
    signature TEXT NOT NULL,
    deleted_at INTEGER NOT NULL,
    PRIMARY KEY (author, id)
);
CREATE INDEX idx_post_tombstones_author_deleted ON post_tombstones(author, deleted_at DESC);

-- Verified deletions of interactions. An interaction whose (author, id) is listed here is
-- not stored again.
CREATE TABLE interaction_tombstones (
    author TEXT NOT NULL,
    id TEXT NOT NULL,
    deleted_at INTEGER NOT NULL,
    PRIMARY KEY (author, id)
);
CREATE INDEX idx_interaction_tombstones_author_deleted
    ON interaction_tombstones(author, deleted_at DESC);

CREATE TABLE bookmarks (
    post_id TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'active',
    last_changed_at INTEGER NOT NULL DEFAULT 0
);

-- Deleting a post deletes its notifications by either post column.
CREATE TABLE notifications (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    actor TEXT NOT NULL,
    target_post_id TEXT,
    post_id TEXT,
    timestamp INTEGER NOT NULL,
    read INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_notifications_unread ON notifications(read, timestamp DESC);
CREATE INDEX idx_notifications_timestamp_id ON notifications(timestamp DESC, id DESC);
CREATE INDEX idx_notifications_post_id ON notifications(post_id);
CREATE INDEX idx_notifications_target_post_id ON notifications(target_post_id);

-- Direct messages

CREATE TABLE dm_conversations (
    conversation_id TEXT PRIMARY KEY,
    peer_pubkey TEXT NOT NULL UNIQUE,
    last_message_at INTEGER NOT NULL DEFAULT 0,
    last_message_preview TEXT NOT NULL DEFAULT '',
    unread_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_dm_conversations_last_msg ON dm_conversations(last_message_at DESC);

CREATE TABLE dm_messages (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    from_pubkey TEXT NOT NULL,
    to_pubkey TEXT NOT NULL,
    content TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    media_json TEXT NOT NULL DEFAULT '[]',
    read INTEGER NOT NULL DEFAULT 0,
    delivered INTEGER NOT NULL DEFAULT 0,
    reply_to TEXT,
    FOREIGN KEY (conversation_id) REFERENCES dm_conversations(conversation_id)
);
-- get_dm_messages orders by (timestamp DESC, id DESC).
CREATE INDEX idx_dm_messages_conv_time_id ON dm_messages(conversation_id, timestamp DESC, id DESC);
CREATE INDEX idx_dm_messages_time ON dm_messages(timestamp DESC, id DESC);

-- Payloads not yet acknowledged by a device of the recipient.
CREATE TABLE dm_outbox (
    message_id TEXT PRIMARY KEY,
    peer_pubkey TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_dm_outbox_due ON dm_outbox(next_attempt_at);
CREATE INDEX idx_dm_outbox_peer ON dm_outbox(peer_pubkey);

-- Discovery servers and preferences

CREATE TABLE servers (
    url TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    node_id TEXT NOT NULL DEFAULT '',
    registered_at INTEGER,
    visibility TEXT NOT NULL DEFAULT 'public',
    added_at INTEGER NOT NULL,
    -- `updated_at` of the last own profile the server accepted. A registered server with
    -- an older value receives the current profile again.
    profile_synced_at INTEGER NOT NULL DEFAULT 0,
    -- Local time of the last own profile the server accepted. A registered server not
    -- sent the profile within `SERVER_PROFILE_REFRESH` receives it again, so the server
    -- does not expire the registration for inactivity.
    profile_sent_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE preferences (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
