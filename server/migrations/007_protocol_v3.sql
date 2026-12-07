-- Protocol version 3: peers encode messages with postcard, and signed bytes are the
-- postcard encoding of a tuple with a `proscenium/<type>/3` tag. Post ids are derived
-- from those bytes too. Rows stored under version 2 cannot be verified or matched by id,
-- so every row is deleted. Users register again.

DELETE FROM interactions;
DELETE FROM interaction_tombstones;
DELETE FROM post_tombstones;
DELETE FROM posts;
-- The full-text index holds only what the `posts_ad` trigger left; rebuild it empty.
INSERT INTO posts_fts(posts_fts) VALUES('rebuild');
DELETE FROM trending_hashtags;
DELETE FROM registrations;
