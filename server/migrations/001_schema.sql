-- Registrations, the posts and interactions of Public users, the full-text index of the
-- posts and the trending tags.

-- One row per master pubkey that registered. Unregistration sets is_active = 0 and clears
-- every column except the pubkey, the timestamps and the three replay/downgrade floors
-- (last_request_timestamp, profile_updated_at, announcement_version); the row is deleted
-- once it has been inactive for long enough (`Storage::prune_inactive_registrations`).
CREATE TABLE registrations (
    pubkey TEXT PRIMARY KEY,
    registered_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1,
    -- Visibility named in the registration request: 'public' or 'listed'.
    requested_visibility TEXT NOT NULL,
    -- Visibility of the newest stored profile: 'public' or 'listed'; NULL if none is stored.
    profile_visibility TEXT,
    -- 'public' if requested_visibility is 'public' and profile_visibility is not 'listed',
    -- else 'listed'. Posts are stored and served only while this is 'public'.
    visibility TEXT NOT NULL,
    display_name TEXT,
    bio TEXT,
    avatar_hash TEXT,
    -- NodeId of the device that sent the registration request.
    transport_node_id TEXT,
    -- JSON array of the NodeIds in the newest accepted device announcement.
    device_node_ids_json TEXT,
    -- Greatest `timestamp` of an accepted signed HTTP request.
    last_request_timestamp INTEGER NOT NULL DEFAULT 0,
    -- `updated_at` of the newest accepted profile.
    profile_updated_at INTEGER NOT NULL DEFAULT 0,
    -- `version` of the newest accepted device announcement.
    announcement_version INTEGER NOT NULL DEFAULT 0,
    -- Signatures of the stored profile and device list. Between two profiles with the same
    -- `updated_at`, or two device lists with the same version, the one with the greater
    -- signature string is stored, so the stored row does not depend on arrival order. NULL
    -- while none is stored.
    profile_signature TEXT,
    announcement_signature TEXT,
    -- Time in milliseconds of the last sync that completed with a device of the user; 0 if
    -- none completed during the current registration. Syncs of a user with 0 wait for the
    -- smaller pool of sync permits.
    last_synced_at INTEGER NOT NULL DEFAULT 0,
    -- Server time in milliseconds of the last accepted signed request or completed sync of
    -- the registration. An active registration without either for
    -- `limits.registration_expiry_days` is deactivated.
    last_active_at INTEGER NOT NULL DEFAULT 0,
    -- 1 if the registration was deactivated for inactivity: a profile update for it is then
    -- answered 410, so the client registers again. 0 otherwise.
    expired INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_registrations_active ON registrations(is_active, last_seen DESC);

-- `seq` is the rowid referenced by posts_fts. An explicit INTEGER PRIMARY KEY keeps its
-- value across VACUUM.
CREATE TABLE posts (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL,
    author TEXT NOT NULL REFERENCES registrations(pubkey),
    content TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    media_json TEXT,
    reply_to TEXT,
    reply_to_author TEXT,
    quote_of TEXT,
    quote_of_author TEXT,
    signature TEXT NOT NULL,
    indexed_at INTEGER NOT NULL,
    UNIQUE (author, id)
);

CREATE INDEX idx_posts_timestamp ON posts(timestamp DESC, id DESC);
CREATE INDEX idx_posts_author_timestamp ON posts(author, timestamp DESC, id DESC);
CREATE INDEX idx_posts_reply_to ON posts(reply_to_author, reply_to);
CREATE INDEX idx_posts_quote_of ON posts(quote_of_author, quote_of);

-- Ids of posts their author deleted. A post whose (author, id) is listed is not stored again.
CREATE TABLE post_tombstones (
    author TEXT NOT NULL REFERENCES registrations(pubkey),
    id TEXT NOT NULL,
    deleted_at INTEGER NOT NULL,
    PRIMARY KEY (author, id)
) WITHOUT ROWID;

CREATE TABLE interactions (
    id TEXT NOT NULL,
    author TEXT NOT NULL REFERENCES registrations(pubkey),
    kind TEXT NOT NULL,
    target_post_id TEXT NOT NULL,
    target_author TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    signature TEXT NOT NULL,
    indexed_at INTEGER NOT NULL,
    PRIMARY KEY (author, id)
);

CREATE INDEX idx_interactions_target ON interactions(target_author, target_post_id, kind, author);
CREATE INDEX idx_interactions_author ON interactions(author, timestamp DESC);
CREATE INDEX idx_interactions_timestamp ON interactions(timestamp);

-- Signed deletions of interactions. An interaction with a stored deletion is not
-- inserted again.
CREATE TABLE interaction_tombstones (
    author TEXT NOT NULL REFERENCES registrations(pubkey),
    id TEXT NOT NULL,
    deleted_at INTEGER NOT NULL,
    PRIMARY KEY (author, id)
) WITHOUT ROWID;

-- The full-text index of the posts, kept by the two triggers below.
CREATE VIRTUAL TABLE posts_fts USING fts5(
    content,
    content=posts,
    content_rowid=seq,
    tokenize='unicode61'
);

CREATE TRIGGER posts_ai AFTER INSERT ON posts BEGIN
    INSERT INTO posts_fts(rowid, content) VALUES (new.seq, new.content);
END;

CREATE TRIGGER posts_ad AFTER DELETE ON posts BEGIN
    INSERT INTO posts_fts(posts_fts, rowid, content) VALUES('delete', old.seq, old.content);
END;

CREATE TABLE trending_hashtags (
    tag TEXT PRIMARY KEY,
    post_count INTEGER NOT NULL,
    unique_authors INTEGER NOT NULL,
    latest_post_at INTEGER NOT NULL,
    score REAL NOT NULL,
    computed_at INTEGER NOT NULL
);
