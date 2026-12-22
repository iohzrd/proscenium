-- Conversations the user deleted: the messages with `peer_pubkey` up to `through`
-- (Unix ms, inclusive). Device sync sends the rows to the user's other devices, which
-- delete the same messages, and no device stores them again from another.
CREATE TABLE dm_deletions (
    peer_pubkey TEXT PRIMARY KEY,
    through INTEGER NOT NULL
);
