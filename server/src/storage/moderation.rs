//! Reports, and the users and posts the operator removed.

use super::{Storage, to_i64};
use protocol::{Id, Pubkey, ReportRequest, now_millis};
use sqlx::FromRow;

/// A stored report.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct StoredReport {
    pub id: i64,
    pub created_at: i64,
    pub target_pubkey: Pubkey,
    pub target_post_id: Option<Id>,
    pub reason: String,
    pub details: String,
    pub contact: String,
    /// `web` or `api`.
    pub source: String,
    pub resolved_at: Option<i64>,
}

const HOUR_MS: u64 = 60 * 60 * 1000;

impl Storage {
    /// Store `report`, which came in through `source`, and return its id. Nothing is
    /// stored, and the result is `None`, if `max_per_hour` reports were stored within the
    /// last hour: the reports are not authenticated, so their rate is limited as a whole.
    pub async fn insert_report(
        &self,
        report: &ReportRequest,
        source: &str,
        max_per_hour: u32,
    ) -> anyhow::Result<Option<i64>> {
        let now = now_millis();
        let mut tx = self.begin_write().await?;
        let recent: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reports WHERE created_at > ?1")
            .bind(to_i64(now.saturating_sub(HOUR_MS)))
            .fetch_one(&mut *tx)
            .await?;
        if recent >= i64::from(max_per_hour) {
            return Ok(None);
        }
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO reports
                (created_at, target_pubkey, target_post_id, reason, details, contact, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             RETURNING id",
        )
        .bind(to_i64(now))
        .bind(&report.target)
        .bind(&report.post)
        .bind(report.reason.as_str())
        .bind(&report.details)
        .bind(&report.contact)
        .bind(source)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(id))
    }

    /// The reports that are not resolved, or with `resolved_too` every report, oldest
    /// first.
    pub async fn list_reports(&self, resolved_too: bool) -> anyhow::Result<Vec<StoredReport>> {
        let reports = sqlx::query_as(
            "SELECT id, created_at, target_pubkey, target_post_id, reason, details, contact,
                    source, resolved_at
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

    /// Remove the post `id` of `author` and keep it from being stored again, as a deletion
    /// by its author does (`apply_tombstones`). Returns whether the post was stored.
    pub async fn remove_post(&self, author: &Pubkey, id: &Id) -> anyhow::Result<bool> {
        Ok(self
            .apply_tombstones(author, std::slice::from_ref(id))
            .await?
            > 0)
    }
}
