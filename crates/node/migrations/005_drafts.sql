-- The text of posts the user began and has not sent: one row per thing being written
-- ("post", "reply:<post id>" or "quote:<post id>"). Local to this device.
CREATE TABLE drafts (
    key TEXT PRIMARY KEY,
    content TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
