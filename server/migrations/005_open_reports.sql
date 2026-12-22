-- Each report looks for an open report of the same post (or user) and reason, which it
-- then is a duplicate of and is not stored (`Storage::insert_report`).
CREATE INDEX idx_reports_open ON reports(target_pubkey, target_post_id, reason)
    WHERE resolved_at IS NULL;
