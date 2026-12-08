-- Protocol version 4 for posts: an attachment may carry a video's poster, and a post's
-- id and signature cover the postcard encoding of a tuple with a `proscenium/post/4` or
-- `proscenium/post-id/4` tag. Posts stored under version 3 cannot be verified or matched
-- by id, so they are deleted, with the interactions and tombstones that name them.
-- Registrations stay.

DELETE FROM interactions;
DELETE FROM interaction_tombstones;
DELETE FROM post_tombstones;
DELETE FROM posts;
-- The full-text index holds only what the `posts_ad` trigger left; rebuild it empty.
INSERT INTO posts_fts(posts_fts) VALUES('rebuild');
DELETE FROM trending_hashtags;
