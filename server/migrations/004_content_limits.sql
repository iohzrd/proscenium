-- Per-user limits on deletions, and the content of users that stopped being public, which
-- is deleted in batches.

-- The oldest deletions of an author are deleted first once the author has more than
-- `limits.max_tombstones_per_user`.
CREATE INDEX idx_post_tombstones_author_deleted ON post_tombstones(author, deleted_at, id);
CREATE INDEX idx_interaction_tombstones_author_deleted
    ON interaction_tombstones(author, deleted_at, id);

-- A user whose registration stopped being active with public visibility. Their posts,
-- interactions and deletions stored up to `requested_at` (server time in milliseconds) are
-- deleted in batches after the change commits (`Storage::purge_pending_content`); the row is
-- deleted when none is left. A row left by a stopped server is worked off at the next start.
CREATE TABLE content_purges (
    pubkey TEXT PRIMARY KEY,
    requested_at INTEGER NOT NULL
) WITHOUT ROWID;
