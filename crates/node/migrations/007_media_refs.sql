-- The blobs that stored posts, direct messages and profiles name, kept by the triggers
-- below: which of some blobs nothing names is then read from these rows alone, not from
-- every post and message. `source` is 'post', 'dm' or 'avatar'; `owner` is the post's
-- author and id joined by '/', the message's id, or the profile's pubkey.
CREATE TABLE media_refs (
    hash TEXT NOT NULL,
    source TEXT NOT NULL,
    owner TEXT NOT NULL
);
CREATE INDEX idx_media_refs_hash ON media_refs(hash);
CREATE INDEX idx_media_refs_owner ON media_refs(source, owner);

CREATE TRIGGER media_refs_post_insert AFTER INSERT ON posts
WHEN NEW.media_json != '[]'
BEGIN
    INSERT INTO media_refs (hash, source, owner)
    SELECT hash, 'post', NEW.author || '/' || NEW.id FROM (
        SELECT json_extract(value, '$.hash') AS hash FROM json_each(NEW.media_json)
        UNION
        SELECT json_extract(value, '$.poster.hash') FROM json_each(NEW.media_json)
    ) WHERE hash IS NOT NULL;
END;

CREATE TRIGGER media_refs_post_update AFTER UPDATE OF media_json ON posts
BEGIN
    DELETE FROM media_refs WHERE source = 'post' AND owner = OLD.author || '/' || OLD.id;
    INSERT INTO media_refs (hash, source, owner)
    SELECT hash, 'post', NEW.author || '/' || NEW.id FROM (
        SELECT json_extract(value, '$.hash') AS hash FROM json_each(NEW.media_json)
        UNION
        SELECT json_extract(value, '$.poster.hash') FROM json_each(NEW.media_json)
    ) WHERE hash IS NOT NULL;
END;

CREATE TRIGGER media_refs_post_delete AFTER DELETE ON posts
WHEN OLD.media_json != '[]'
BEGIN
    DELETE FROM media_refs WHERE source = 'post' AND owner = OLD.author || '/' || OLD.id;
END;

CREATE TRIGGER media_refs_dm_insert AFTER INSERT ON dm_messages
WHEN NEW.media_json != '[]'
BEGIN
    INSERT INTO media_refs (hash, source, owner)
    SELECT hash, 'dm', NEW.id FROM (
        SELECT json_extract(value, '$.hash') AS hash FROM json_each(NEW.media_json)
        UNION
        SELECT json_extract(value, '$.poster.hash') FROM json_each(NEW.media_json)
    ) WHERE hash IS NOT NULL;
END;

CREATE TRIGGER media_refs_dm_update AFTER UPDATE OF media_json ON dm_messages
BEGIN
    DELETE FROM media_refs WHERE source = 'dm' AND owner = OLD.id;
    INSERT INTO media_refs (hash, source, owner)
    SELECT hash, 'dm', NEW.id FROM (
        SELECT json_extract(value, '$.hash') AS hash FROM json_each(NEW.media_json)
        UNION
        SELECT json_extract(value, '$.poster.hash') FROM json_each(NEW.media_json)
    ) WHERE hash IS NOT NULL;
END;

CREATE TRIGGER media_refs_dm_delete AFTER DELETE ON dm_messages
WHEN OLD.media_json != '[]'
BEGIN
    DELETE FROM media_refs WHERE source = 'dm' AND owner = OLD.id;
END;

CREATE TRIGGER media_refs_avatar_insert AFTER INSERT ON profiles
WHEN NEW.avatar_hash IS NOT NULL
BEGIN
    INSERT INTO media_refs (hash, source, owner) VALUES (NEW.avatar_hash, 'avatar', NEW.pubkey);
END;

CREATE TRIGGER media_refs_avatar_update AFTER UPDATE OF avatar_hash ON profiles
BEGIN
    DELETE FROM media_refs WHERE source = 'avatar' AND owner = OLD.pubkey;
    INSERT INTO media_refs (hash, source, owner)
    SELECT NEW.avatar_hash, 'avatar', NEW.pubkey WHERE NEW.avatar_hash IS NOT NULL;
END;

CREATE TRIGGER media_refs_avatar_delete AFTER DELETE ON profiles
BEGIN
    DELETE FROM media_refs WHERE source = 'avatar' AND owner = OLD.pubkey;
END;

-- The rows stored before this migration.
INSERT INTO media_refs (hash, source, owner)
SELECT hash, 'post', owner FROM (
    SELECT json_extract(media.value, '$.hash') AS hash, posts.author || '/' || posts.id AS owner
    FROM posts, json_each(posts.media_json) AS media
    UNION
    SELECT json_extract(media.value, '$.poster.hash'), posts.author || '/' || posts.id
    FROM posts, json_each(posts.media_json) AS media
) WHERE hash IS NOT NULL;
INSERT INTO media_refs (hash, source, owner)
SELECT hash, 'dm', owner FROM (
    SELECT json_extract(media.value, '$.hash') AS hash, dm_messages.id AS owner
    FROM dm_messages, json_each(dm_messages.media_json) AS media
    UNION
    SELECT json_extract(media.value, '$.poster.hash'), dm_messages.id
    FROM dm_messages, json_each(dm_messages.media_json) AS media
) WHERE hash IS NOT NULL;
INSERT INTO media_refs (hash, source, owner)
SELECT avatar_hash, 'avatar', pubkey FROM profiles WHERE avatar_hash IS NOT NULL;
