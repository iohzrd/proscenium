//! Reports, and the users and posts the operator removed.

use super::{Storage, to_i64};
use protocol::{Id, Pubkey, ReportReason, ReportRequest, now_millis};
use sqlx::FromRow;

/// A stored report.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct StoredReport {
    pub id: i64,
    pub created_at: i64,
    pub target_pubkey: Pubkey,
    pub target_post_id: Option<Id>,
    pub reason: String,
    /// `web` or `api`.
    pub source: String,
    pub resolved_at: Option<i64>,
}

const HOUR_MS: u64 = 60 * 60 * 1000;

/// What `Storage::insert_report` did with a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportOutcome {
    /// Stored under this id.
    Stored(i64),
    /// Not stored: the report with this id, not resolved yet, names the same user, post
    /// and reason.
    Duplicate(i64),
    /// Not stored: the hourly limit of reports of its kind is reached (reports about the
    /// safety of children have their own).
    OverLimit,
    /// Not stored: the server knows nothing of the user reported, who has no active
    /// registration and was not removed by the operator. The post named need not be
    /// stored: the server keeps only public users' posts, and not all of them.
    Unknown,
}

/// What `Storage::remove_post` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostRemoval {
    /// The post was stored and is deleted.
    pub deleted: bool,
    /// The post was not removed before.
    pub newly_removed: bool,
}

/// How many times `max_reports_per_hour` reports about the safety of children may be
/// stored in an hour, on a limit of their own.
const CHILD_SAFETY_FACTOR: i64 = 10;

impl Storage {
    /// Store `report`, which came in through `source`.
    ///
    /// A report of a user the server knows nothing of (`ReportOutcome::Unknown`) is not
    /// stored and not counted. A report that repeats an open report (same user, post and
    /// reason, not resolved) is not stored and not counted. The reports are not
    /// authenticated, so their rate is limited as a whole: nothing is stored if
    /// `max_per_hour` reports were stored within the last hour. Reports about the safety
    /// of children are neither limited by nor counted against `max_per_hour`, so that
    /// other reports cannot crowd them out, but have a limit of their own,
    /// `CHILD_SAFETY_FACTOR` times as many; `max_per_hour` 0, which closes reporting,
    /// refuses them too.
    pub async fn insert_report(
        &self,
        report: &ReportRequest,
        source: &str,
        max_per_hour: u32,
    ) -> anyhow::Result<ReportOutcome> {
        if max_per_hour == 0 {
            return Ok(ReportOutcome::OverLimit);
        }
        let now = now_millis();
        let mut tx = self.begin_write().await?;
        if !Self::is_known(&mut tx, report).await? {
            return Ok(ReportOutcome::Unknown);
        }
        let open: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM reports
             WHERE target_pubkey = ?1 AND target_post_id IS ?2 AND reason = ?3
               AND resolved_at IS NULL
             LIMIT 1",
        )
        .bind(&report.target)
        .bind(&report.post)
        .bind(report.reason.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = open {
            return Ok(ReportOutcome::Duplicate(id));
        }
        let child_safety = report.reason == ReportReason::ChildSafety;
        let limit = if child_safety {
            i64::from(max_per_hour) * CHILD_SAFETY_FACTOR
        } else {
            i64::from(max_per_hour)
        };
        // Child safety reports are counted apart from the others.
        let recent: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM reports
             WHERE created_at > ?1 AND (reason = ?2) = ?3",
        )
        .bind(to_i64(now.saturating_sub(HOUR_MS)))
        .bind(ReportReason::ChildSafety.as_str())
        .bind(child_safety)
        .fetch_one(&mut *tx)
        .await?;
        if recent >= limit {
            if child_safety {
                tracing::warn!("the hourly limit of child safety reports is reached");
            }
            return Ok(ReportOutcome::OverLimit);
        }
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO reports
                (created_at, target_pubkey, target_post_id, reason, source)
             VALUES (?1, ?2, ?3, ?4, ?5)
             RETURNING id",
        )
        .bind(to_i64(now))
        .bind(&report.target)
        .bind(&report.post)
        .bind(report.reason.as_str())
        .bind(source)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ReportOutcome::Stored(id))
    }

    /// Whether the server knows the user `report` names: they have an active
    /// registration or were removed. The post is not checked: a Listed or Private user's
    /// posts, and posts past the retention or the per-user limit, are not stored, yet the
    /// operator can act on a report of one by removing its author.
    async fn is_known(
        conn: &mut sqlx::SqliteConnection,
        report: &ReportRequest,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM registrations WHERE pubkey = ?1 AND is_active = 1)
                 OR EXISTS (SELECT 1 FROM banned_users WHERE pubkey = ?1)",
        )
        .bind(&report.target)
        .fetch_one(conn)
        .await
    }

    /// Delete the reports resolved before `before_ms`. Returns how many were deleted.
    pub async fn prune_resolved_reports(&self, before_ms: i64) -> anyhow::Result<u64> {
        let result = sqlx::query("DELETE FROM reports WHERE resolved_at < ?1")
            .bind(before_ms)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// The reports that are not resolved, or with `resolved_too` every report, oldest
    /// first.
    pub async fn list_reports(&self, resolved_too: bool) -> anyhow::Result<Vec<StoredReport>> {
        let reports = sqlx::query_as(
            "SELECT id, created_at, target_pubkey, target_post_id, reason, source, resolved_at
             FROM reports WHERE ?1 OR resolved_at IS NULL ORDER BY created_at, id",
        )
        .bind(resolved_too)
        .fetch_all(&self.pool)
        .await?;
        Ok(reports)
    }

    /// Mark the reports `ids` as resolved now. Returns how many were not resolved before.
    pub async fn resolve_reports(&self, ids: &[i64]) -> anyhow::Result<u64> {
        let now = to_i64(now_millis());
        let mut tx = self.begin_write().await?;
        let mut resolved = 0;
        for id in ids {
            resolved += sqlx::query(
                "UPDATE reports SET resolved_at = ?2 WHERE id = ?1 AND resolved_at IS NULL",
            )
            .bind(id)
            .bind(now)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }
        tx.commit().await?;
        Ok(resolved)
    }

    /// Remove the user `pubkey`: deactivate their registration, delete their posts,
    /// interactions and deletions, and refuse a new registration
    /// (`Rejection::Removed`), in one transaction. Returns whether the user had an active
    /// registration.
    pub async fn ban_user(&self, pubkey: &Pubkey, reason: &str) -> anyhow::Result<bool> {
        let now = to_i64(now_millis());
        let mut tx = self.begin_write().await?;
        let was_active = Self::load_registration_row(&mut tx, pubkey)
            .await?
            .is_some_and(|row| row.is_active);
        if was_active {
            Self::deactivate(&mut tx, pubkey, now).await?;
        }
        Self::delete_content(&mut tx, pubkey).await?;
        sqlx::query(
            "INSERT INTO banned_users (pubkey, banned_at, reason) VALUES (?1, ?2, ?3)
             ON CONFLICT(pubkey) DO UPDATE SET reason = excluded.reason",
        )
        .bind(pubkey)
        .bind(now)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(was_active)
    }

    /// Accept registrations of `pubkey` again. Returns whether the user was removed.
    pub async fn unban_user(&self, pubkey: &Pubkey) -> anyhow::Result<bool> {
        let result = sqlx::query("DELETE FROM banned_users WHERE pubkey = ?1")
            .bind(pubkey)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Whether the operator removed `pubkey`.
    pub(super) async fn is_banned(
        conn: &mut sqlx::SqliteConnection,
        pubkey: &Pubkey,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM banned_users WHERE pubkey = ?1")
            .bind(pubkey)
            .fetch_one(conn)
            .await
    }

    /// The removed users with the time and the reason of their removal, oldest first.
    pub async fn list_banned(&self) -> anyhow::Result<Vec<(Pubkey, i64, String)>> {
        let banned = sqlx::query_as(
            "SELECT pubkey, banned_at, reason FROM banned_users ORDER BY banned_at, pubkey",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(banned)
    }

    /// Remove the post `id` of `author`: delete it if it is stored, and refuse it from now
    /// on, whatever the registration of `author` is or becomes (`removed_posts`), in one
    /// transaction.
    pub async fn remove_post(&self, author: &Pubkey, id: &Id) -> anyhow::Result<PostRemoval> {
        let now = to_i64(now_millis());
        let mut tx = self.begin_write().await?;
        let newly_removed = sqlx::query(
            "INSERT OR IGNORE INTO removed_posts (author, id, removed_at) VALUES (?1, ?2, ?3)",
        )
        .bind(author)
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        let deleted = sqlx::query("DELETE FROM posts WHERE author = ?1 AND id = ?2")
            .bind(author)
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;
        tx.commit().await?;
        Ok(PostRemoval {
            deleted,
            newly_removed,
        })
    }
}
