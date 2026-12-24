use crate::device_sync::LwwState;
use crate::error::AppError;
use protocol::{
    BookmarkEntry, FollowEntry, FollowRequestEntry, Id, MAX_TIMESTAMP_DRIFT_MS, ModerationEntry,
    Pubkey, now_millis,
};

use super::Storage;

fn is_lww_state(state: &str) -> bool {
    matches!(state, "active" | "removed")
}

fn is_valid_follow_entry(me: &Pubkey, entry: &FollowEntry) -> bool {
    entry.pubkey != *me && is_lww_state(&entry.state)
}

fn is_valid_moderation_entry(entry: &ModerationEntry) -> bool {
    matches!(entry.kind.as_str(), "mute" | "block") && is_lww_state(&entry.state)
}

fn is_valid_bookmark_entry(entry: &BookmarkEntry) -> bool {
    is_lww_state(&entry.state)
}

/// Convert a remote timestamp for storage. A value up to `MAX_TIMESTAMP_DRIFT_MS` after
/// `now` is kept as it is: lowering it to `now` would let an older change on the receiver,
/// sent back to the device with the fast clock, replace the newer change there, as when a
/// follow made on a device a few minutes fast undid an unfollow made since on another. A
/// later value is lowered to that limit, so a device with a clock far ahead cannot store a
/// row that outranks every later change. A local change is stamped
/// `MAX(now, last_changed_at + 1)`, above the stored value, so it replaces such a row all
/// the same.
pub(super) fn stored_timestamp(remote: u64, now: u64) -> i64 {
    i64::try_from(remote.min(now.saturating_add(MAX_TIMESTAMP_DRIFT_MS))).unwrap_or(i64::MAX)
}

impl Storage {
    /// Load the local user's follow, moderation and bookmark rows in key order.
    /// Rows that `merge_*_lww` on another device would skip are left out, so both
    /// devices compute `LwwState::digest` over the same set.
    pub async fn load_lww_state(&self, me: &Pubkey) -> Result<LwwState, AppError> {
        let follow_rows: Vec<(Pubkey, i64, String, i64)> = sqlx::query_as(
            "SELECT followee, followed_at, state, last_changed_at FROM social_graph
             WHERE follower = ?1 AND followed_at IS NOT NULL
             ORDER BY followee",
        )
        .bind(me)
        .fetch_all(&self.pool)
        .await?;
        let follows = follow_rows
            .into_iter()
            .map(
                |(pubkey, followed_at, state, last_changed_at)| FollowEntry {
                    pubkey,
                    followed_at: followed_at as u64,
                    state,
                    last_changed_at: last_changed_at as u64,
                },
            )
            .filter(|entry| is_valid_follow_entry(me, entry))
            .collect();

        let moderation_rows: Vec<(Pubkey, String, i64, String, i64)> = sqlx::query_as(
            "SELECT pubkey, kind, created_at, state, last_changed_at FROM moderation
             ORDER BY pubkey, kind",
        )
        .fetch_all(&self.pool)
        .await?;
        let moderation = moderation_rows
            .into_iter()
            .map(
                |(pubkey, kind, created_at, state, last_changed_at)| ModerationEntry {
                    pubkey,
                    kind,
                    created_at: created_at as u64,
                    state,
                    last_changed_at: last_changed_at as u64,
                },
            )
            .filter(is_valid_moderation_entry)
            .collect();

        let bookmark_rows: Vec<(Id, i64, String, i64)> = sqlx::query_as(
            "SELECT post_id, created_at, state, last_changed_at FROM bookmarks ORDER BY post_id",
        )
        .fetch_all(&self.pool)
        .await?;
        let bookmarks = bookmark_rows
            .into_iter()
            .map(
                |(post_id, created_at, state, last_changed_at)| BookmarkEntry {
                    post_id,
                    created_at: created_at as u64,
                    state,
                    last_changed_at: last_changed_at as u64,
                },
            )
            .filter(is_valid_bookmark_entry)
            .collect();

        // Approved requests and the pending and denied ones that have not expired.
        let request_rows: Vec<(Pubkey, i64, String, i64, i64, i64)> = sqlx::query_as(
            "SELECT pubkey, timestamp, status, created_at, expires_at, decided_at
             FROM follow_requests WHERE status = 'approved' OR expires_at > ?1
             ORDER BY pubkey",
        )
        .bind(now_millis() as i64)
        .fetch_all(&self.pool)
        .await?;
        let follow_requests = request_rows
            .into_iter()
            .map(
                |(pubkey, timestamp, status, created_at, expires_at, decided_at)| {
                    FollowRequestEntry {
                        pubkey,
                        timestamp: timestamp as u64,
                        status,
                        created_at: created_at as u64,
                        expires_at: expires_at as u64,
                        decided_at: decided_at as u64,
                    }
                },
            )
            .filter(|entry| entry.pubkey != *me)
            .collect();

        Ok(LwwState {
            follows,
            moderation,
            bookmarks,
            follow_requests,
        })
    }

    /// Merge follow rows received from another device of the local user `me`.
    ///
    /// A received row replaces the local row only if its `last_changed_at` is greater, or
    /// equal and its `state` greater, so `removed` wins over `active`. Two devices can
    /// stamp different changes with the same time, as a local change is stamped
    /// `MAX(now, last_changed_at + 1)` after a row from a device with a fast clock; without
    /// the tie-break each would keep its own row, and their digests would differ, so all
    /// rows would be sent at every sync for good. Both devices order the rows the same way,
    /// so both keep the same row. Invalid entries are skipped. Returns the entries that
    /// were written.
    pub async fn merge_follows_lww(
        &self,
        me: &Pubkey,
        entries: &[FollowEntry],
    ) -> Result<Vec<FollowEntry>, AppError> {
        let now = now_millis();
        let mut merged = Vec::new();
        for entry in entries {
            if !is_valid_follow_entry(me, entry) {
                continue;
            }
            let result = sqlx::query(
                "INSERT INTO social_graph (follower, followee, followed_at, state, last_changed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(follower, followee) DO UPDATE SET
                    followed_at = excluded.followed_at,
                    state = excluded.state,
                    last_changed_at = excluded.last_changed_at
                 WHERE (excluded.last_changed_at, excluded.state)
                     > (social_graph.last_changed_at, social_graph.state)",
            )
            .bind(me)
            .bind(&entry.pubkey)
            .bind(stored_timestamp(entry.followed_at, now))
            .bind(&entry.state)
            .bind(stored_timestamp(entry.last_changed_at, now))
            .execute(&self.pool)
            .await?;
            if result.rows_affected() > 0 {
                merged.push(entry.clone());
            }
        }
        Ok(merged)
    }

    /// Merge mute and block rows received from another device of the local user.
    /// Same replacement rule as `merge_follows_lww`.
    pub async fn merge_moderation_lww(&self, entries: &[ModerationEntry]) -> Result<u32, AppError> {
        let now = now_millis();
        let mut merged = 0u32;
        for entry in entries {
            if !is_valid_moderation_entry(entry) {
                continue;
            }
            let result = sqlx::query(
                "INSERT INTO moderation (pubkey, kind, created_at, state, last_changed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(pubkey, kind) DO UPDATE SET
                    created_at = excluded.created_at,
                    state = excluded.state,
                    last_changed_at = excluded.last_changed_at
                 WHERE (excluded.last_changed_at, excluded.state)
                     > (moderation.last_changed_at, moderation.state)",
            )
            .bind(&entry.pubkey)
            .bind(&entry.kind)
            .bind(stored_timestamp(entry.created_at, now))
            .bind(&entry.state)
            .bind(stored_timestamp(entry.last_changed_at, now))
            .execute(&self.pool)
            .await?;
            if result.rows_affected() > 0 {
                merged += 1;
            }
        }
        Ok(merged)
    }

    /// Merge bookmark rows received from another device of the local user.
    /// Same replacement rule as `merge_follows_lww`.
    pub async fn merge_bookmarks_lww(&self, entries: &[BookmarkEntry]) -> Result<u32, AppError> {
        let now = now_millis();
        let mut merged = 0u32;
        for entry in entries {
            if !is_valid_bookmark_entry(entry) {
                continue;
            }
            let result = sqlx::query(
                "INSERT INTO bookmarks (post_id, created_at, state, last_changed_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(post_id) DO UPDATE SET
                    created_at = excluded.created_at,
                    state = excluded.state,
                    last_changed_at = excluded.last_changed_at
                 WHERE (excluded.last_changed_at, excluded.state)
                     > (bookmarks.last_changed_at, bookmarks.state)",
            )
            .bind(&entry.post_id)
            .bind(stored_timestamp(entry.created_at, now))
            .bind(&entry.state)
            .bind(stored_timestamp(entry.last_changed_at, now))
            .execute(&self.pool)
            .await?;
            if result.rows_affected() > 0 {
                merged += 1;
            }
        }
        Ok(merged)
    }
}
