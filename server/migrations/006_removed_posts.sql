-- Posts the operator removed (`proscenium-server remove-post`). A listed post is not stored
-- again, whatever the registration of its author is or becomes: unlike `post_tombstones`,
-- the rows are written for an author without an active public registration too, and are
-- neither purged with the author's content nor trimmed to `limits.max_tombstones_per_user`.
CREATE TABLE removed_posts (
    author TEXT NOT NULL,
    id TEXT NOT NULL,
    removed_at INTEGER NOT NULL,
    PRIMARY KEY (author, id)
) WITHOUT ROWID;
