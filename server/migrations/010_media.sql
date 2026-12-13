-- Media of stored posts and avatars of registered users, which the server fetches from the
-- users' devices and serves to its web pages.

-- The blobs the stored posts name: their attachments and the posters of their videos.
-- Triggers keep it, so that every way a post is stored or deleted keeps it right.
CREATE TABLE post_media (
    author TEXT NOT NULL,
    post_id TEXT NOT NULL,
    hash TEXT NOT NULL,
    PRIMARY KEY (author, post_id, hash)
);

CREATE INDEX idx_post_media_hash ON post_media(hash);

CREATE TRIGGER post_media_insert AFTER INSERT ON posts WHEN new.media_json IS NOT NULL
BEGIN
    INSERT OR IGNORE INTO post_media (author, post_id, hash)
    SELECT new.author, new.id, json_extract(a.value, '$.hash')
    FROM json_each(new.media_json) AS a
    WHERE json_extract(a.value, '$.hash') IS NOT NULL;
    INSERT OR IGNORE INTO post_media (author, post_id, hash)
    SELECT new.author, new.id, json_extract(a.value, '$.poster.hash')
    FROM json_each(new.media_json) AS a
    WHERE json_extract(a.value, '$.poster.hash') IS NOT NULL;
END;

CREATE TRIGGER post_media_delete AFTER DELETE ON posts
BEGIN
    DELETE FROM post_media WHERE author = old.author AND post_id = old.id;
END;

INSERT OR IGNORE INTO post_media (author, post_id, hash)
SELECT p.author, p.id, json_extract(a.value, '$.hash')
FROM posts p, json_each(p.media_json) AS a
WHERE p.media_json IS NOT NULL AND json_extract(a.value, '$.hash') IS NOT NULL;

INSERT OR IGNORE INTO post_media (author, post_id, hash)
SELECT p.author, p.id, json_extract(a.value, '$.poster.hash')
FROM posts p, json_each(p.media_json) AS a
WHERE p.media_json IS NOT NULL AND json_extract(a.value, '$.poster.hash') IS NOT NULL;

-- A blob the server fetches or has fetched. A row exists only while a stored post or the
-- profile of an active registration names its hash (`Storage::take_unreferenced_media`).
CREATE TABLE media (
    hash TEXT PRIMARY KEY,
    -- 'pending': fetched at next_attempt_at. 'stored': the file <data_dir>/media/<hash>
    -- holds it. 'refused': not fetched: too large, or not a picture, video or sound.
    state TEXT NOT NULL,
    -- The content type found in the file's first bytes; set when stored.
    mime_type TEXT,
    size INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
) WITHOUT ROWID;

CREATE INDEX idx_media_state ON media(state, next_attempt_at);

CREATE INDEX idx_registrations_avatar ON registrations(avatar_hash)
    WHERE avatar_hash IS NOT NULL;
