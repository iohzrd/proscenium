-- Why the posts of a followed user do not arrive (`access::FollowAccess`): what the node
-- learned when a device of theirs last refused a sync. Rows exist only for followed users
-- whose device refused, and are local to this device.
CREATE TABLE follow_access (
    pubkey TEXT PRIMARY KEY,
    access TEXT NOT NULL
);
