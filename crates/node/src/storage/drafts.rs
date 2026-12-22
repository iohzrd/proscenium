use super::Storage;
use crate::error::AppError;

impl Storage {
    pub async fn get_draft(&self, key: &str) -> Result<Option<String>, AppError> {
        let content = sqlx::query_scalar("SELECT content FROM drafts WHERE key=?1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(content)
    }

    /// Store `content` as the draft `key`, written at `now` (Unix ms).
    pub async fn set_draft(&self, key: &str, content: &str, now: u64) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO drafts (key, content, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET content=?2, updated_at=?3",
        )
        .bind(key)
        .bind(content)
        .bind(now as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_draft(&self, key: &str) -> Result<(), AppError> {
        sqlx::query("DELETE FROM drafts WHERE key=?1")
            .bind(key)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Delete the drafts last written before `cutoff` (Unix ms), except the draft `kept`.
    /// Returns how many were deleted.
    pub async fn delete_drafts_before(&self, cutoff: u64, kept: &str) -> Result<u64, AppError> {
        let result = sqlx::query("DELETE FROM drafts WHERE updated_at < ?1 AND key != ?2")
            .bind(cutoff as i64)
            .bind(kept)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }
}
