use crate::error::AppError;
use protocol::{Id, Pubkey, now_millis};
use sqlx::Row;

use super::Storage;

impl Storage {
    /// Flip the bookmark state of `post_id` in one statement. Returns the new state (`true`
    /// = bookmarked). A removed bookmark is kept as a row with `state='removed'` so that
    /// device sync delivers the removal to the user's other devices; `last_changed_at` is
    /// set above the stored value, so device sync keeps this change even if the clock
    /// moved backwards.
    pub async fn toggle_bookmark(&self, post_id: &Id) -> Result<bool, AppError> {
        let now = now_millis() as i64;
        let state: String = sqlx::query_scalar(
            "INSERT INTO bookmarks (post_id, created_at, state, last_changed_at)
             VALUES (?1, ?2, 'active', ?2)
             ON CONFLICT(post_id) DO UPDATE SET
                state = CASE WHEN bookmarks.state = 'active' THEN 'removed' ELSE 'active' END,
                created_at = CASE WHEN bookmarks.state = 'active'
                                  THEN bookmarks.created_at ELSE ?2 END,
                last_changed_at = MAX(?2, bookmarks.last_changed_at + 1)
             RETURNING state",
        )
        .bind(post_id)
        .bind(now)
        .fetch_one(&self.pool)
        .await?;
        Ok(state == "active")
    }

    pub async fn is_bookmarked(&self, post_id: &Id) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM bookmarks WHERE post_id=?1 AND state='active'",
        )
        .bind(post_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Mute `pubkey`. As for every change of a mute or block, `last_changed_at` is set
    /// above the stored value, like `toggle_bookmark` does.
    pub async fn mute_user(&self, pubkey: &Pubkey) -> Result<(), AppError> {
        let now = now_millis() as i64;
        sqlx::query(
            "INSERT INTO moderation (pubkey, kind, created_at, state, last_changed_at) VALUES (?1, 'mute', ?2, 'active', ?2)
             ON CONFLICT(pubkey, kind) DO UPDATE SET
                state='active', last_changed_at=MAX(?2, moderation.last_changed_at + 1)",
        )
        .bind(pubkey)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn unmute_user(&self, pubkey: &Pubkey) -> Result<(), AppError> {
        let now = now_millis() as i64;
        sqlx::query(
            "UPDATE moderation SET state='removed', last_changed_at=MAX(?2, last_changed_at + 1)
             WHERE pubkey=?1 AND kind='mute'",
        )
        .bind(pubkey)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn is_muted(&self, pubkey: &Pubkey) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM moderation WHERE pubkey=?1 AND kind='mute' AND state='active'",
        )
        .bind(pubkey)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    pub async fn get_muted_pubkeys(&self) -> Result<Vec<Pubkey>, AppError> {
        let rows = sqlx::query(
            "SELECT pubkey FROM moderation WHERE kind='mute' AND state='active' ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    pub async fn block_user(&self, pubkey: &Pubkey) -> Result<(), AppError> {
        let now = now_millis() as i64;
        sqlx::query(
            "INSERT INTO moderation (pubkey, kind, created_at, state, last_changed_at) VALUES (?1, 'block', ?2, 'active', ?2)
             ON CONFLICT(pubkey, kind) DO UPDATE SET
                state='active', last_changed_at=MAX(?2, moderation.last_changed_at + 1)",
        )
        .bind(pubkey)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Delete what is stored of the blocked user `author`: their posts and interactions
    /// as `delete_author_content` does, with those posts' media and the deletions of both;
    /// and mark their avatar for removal unless another profile, a post or a direct
    /// message names it. One transaction. Returns the number of posts deleted.
    pub async fn delete_blocked_user_content(&self, author: &Pubkey) -> Result<u64, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let deleted = Self::delete_posts_by_author_in(&mut tx, author).await?;
        Self::delete_interactions_by_author_in(&mut tx, author).await?;
        let avatar: Option<Option<String>> =
            sqlx::query_scalar("SELECT avatar_hash FROM profiles WHERE pubkey=?1")
                .bind(author)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(avatar) = avatar.flatten() {
            Self::mark_unreferenced_media_for_removal(&mut tx, &[avatar]).await?;
        }
        tx.commit().await?;
        Ok(deleted)
    }

    /// Remove the block of `pubkey`. The denial of `pubkey` as a follower, which the block
    /// made, ends with it: `pubkey` may request to follow again.
    pub async fn unblock_user(&self, pubkey: &Pubkey) -> Result<(), AppError> {
        let now = now_millis() as i64;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "UPDATE moderation SET state='removed', last_changed_at=MAX(?2, last_changed_at + 1)
             WHERE pubkey=?1 AND kind='block'",
        )
        .bind(pubkey)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        super::follow_requests::delete_denials_ended_by_unblock_tx(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn is_blocked(&self, pubkey: &Pubkey) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM moderation WHERE pubkey=?1 AND kind='block' AND state='active'",
        )
        .bind(pubkey)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    pub async fn get_blocked_pubkeys(&self) -> Result<Vec<Pubkey>, AppError> {
        let rows = sqlx::query(
            "SELECT pubkey FROM moderation WHERE kind='block' AND state='active' ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    pub async fn is_hidden(&self, pubkey: &Pubkey) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM moderation WHERE pubkey=?1 AND state='active'",
        )
        .bind(pubkey)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }
}
