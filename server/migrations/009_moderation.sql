-- Reports of users and posts, from the report form and `POST /api/v1/reports`, and the
-- users the operator removed.

CREATE TABLE reports (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at INTEGER NOT NULL,
    -- The reported user, and the post of theirs that is reported; without a post the
    -- user is reported.
    target_pubkey TEXT NOT NULL,
    target_post_id TEXT,
    -- A `protocol::ReportReason`.
    reason TEXT NOT NULL,
    details TEXT NOT NULL,
    -- An address the reporter chose to leave; empty if none.
    contact TEXT NOT NULL,
    -- 'web' (the report form) or 'api'.
    source TEXT NOT NULL,
    -- Set once the operator handled the report.
    resolved_at INTEGER
);
CREATE INDEX idx_reports_created_at ON reports(created_at);

-- A removed user has no registration, and a new one is refused.
CREATE TABLE banned_users (
    pubkey TEXT PRIMARY KEY,
    banned_at INTEGER NOT NULL,
    reason TEXT NOT NULL
);
