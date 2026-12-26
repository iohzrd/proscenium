use crate::error::AppError;
use protocol::Pubkey;

use super::Storage;

/// Non-followed authors whose synced content is kept.
pub const MAX_VIEWED_AUTHORS: i64 = 50;
/// Posts, and interactions, kept per non-followed author.
pub const MAX_VIEWED_AUTHOR_ITEMS: i64 = 2_000;

impl Storage {
    /// Record that a profile view synced the content of `author`, whom the local user does
    /// not follow, at `now`. Keeps the newest `MAX_VIEWED_AUTHORS` records and returns the
    /// authors whose records were dropped; the caller deletes their content.
    pub async fn record_viewed_author(
        &self,
        author: &Pubkey,
        now: u64,
    ) -> Result<Vec<Pubkey>, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "INSERT INTO viewed_authors (pubkey, synced_at) VALUES (?1, ?2)
             ON CONFLICT(pubkey) DO UPDATE SET synced_at = excluded.synced_at",
        )
        .bind(author)
        .bind(i64::try_from(now).unwrap_or(i64::MAX))
        .execute(&mut *tx)
        .await?;
        let dropped: Vec<Pubkey> = sqlx::query_scalar(
            "DELETE FROM viewed_authors WHERE pubkey IN (
                 SELECT pubkey FROM viewed_authors ORDER BY synced_at DESC, pubkey
                 LIMIT -1 OFFSET ?1
             ) RETURNING pubkey",
        )
        .bind(MAX_VIEWED_AUTHORS)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(dropped)
    }

    /// The recorded authors.
    pub async fn get_viewed_authors(&self) -> Result<Vec<Pubkey>, AppError> {
        let authors = sqlx::query_scalar("SELECT pubkey FROM viewed_authors")
            .fetch_all(&self.pool)
            .await?;
        Ok(authors)
    }

    /// Delete the records of the authors synced before `cutoff` and return them; the
    /// caller deletes their content.
    pub async fn take_viewed_authors_before(&self, cutoff: u64) -> Result<Vec<Pubkey>, AppError> {
        let authors =
            sqlx::query_scalar("DELETE FROM viewed_authors WHERE synced_at < ?1 RETURNING pubkey")
                .bind(i64::try_from(cutoff).unwrap_or(i64::MAX))
                .fetch_all(&self.pool)
                .await?;
        Ok(authors)
    }

    /// Keep the newest `MAX_VIEWED_AUTHOR_ITEMS` posts and the newest
    /// `MAX_VIEWED_AUTHOR_ITEMS` interactions of `author` and delete the others, with the
    /// notifications about the deleted posts, and mark for removal the media of those
    /// posts that nothing else stored names (`mark_unreferenced_media_for_removal`).
    /// Returns the number of posts deleted.
    pub async fn trim_author_content(&self, author: &Pubkey) -> Result<u64, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        const EXCESS_POSTS: &str = "SELECT id FROM posts WHERE author=?1
             ORDER BY timestamp DESC, id DESC LIMIT -1 OFFSET ?2";
        let media: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT DISTINCT hash FROM media_refs
             WHERE source = 'post' AND owner IN (SELECT ?1 || '/' || id FROM ({EXCESS_POSTS}))"
        )))
        .bind(author)
        .bind(MAX_VIEWED_AUTHOR_ITEMS)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM notifications
             WHERE post_id IN ({EXCESS_POSTS}) OR target_post_id IN ({EXCESS_POSTS})"
        )))
        .bind(author)
        .bind(MAX_VIEWED_AUTHOR_ITEMS)
        .execute(&mut *tx)
        .await?;
        let posts = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM posts WHERE author=?1 AND id IN ({EXCESS_POSTS})"
        )))
        .bind(author)
        .bind(MAX_VIEWED_AUTHOR_ITEMS)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query(
            "DELETE FROM interactions WHERE author=?1 AND id IN (
                 SELECT id FROM interactions WHERE author=?1
                 ORDER BY timestamp DESC, id DESC LIMIT -1 OFFSET ?2
             )",
        )
        .bind(author)
        .bind(MAX_VIEWED_AUTHOR_ITEMS)
        .execute(&mut *tx)
        .await?;
        Self::mark_unreferenced_media_for_removal(&mut tx, &media).await?;
        tx.commit().await?;
        Ok(posts)
    }

    /// The earliest timestamp of the content of `author` that a sync of a user the local
    /// user does not follow requests (`SyncRequest::since`): the latest of the timestamp
    /// of the oldest of the newest `MAX_VIEWED_AUTHOR_ITEMS` posts and that of the oldest
    /// of the newest `MAX_VIEWED_AUTHOR_ITEMS` interactions, for each kept up to that
    /// limit. An older post or interaction would be deleted again by
    /// `trim_author_content`, so it is not requested. 0 below both limits: older content
    /// may not have been received yet.
    pub async fn viewed_author_since(&self, author: &Pubkey) -> Result<u64, AppError> {
        let floor: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(floor) FROM (
                 SELECT (SELECT timestamp FROM posts WHERE author=?1
                         ORDER BY timestamp DESC, id DESC LIMIT 1 OFFSET ?2) AS floor
                 UNION ALL
                 SELECT (SELECT timestamp FROM interactions WHERE author=?1
                         ORDER BY timestamp DESC, id DESC LIMIT 1 OFFSET ?2)
             )",
        )
        .bind(author)
        .bind(MAX_VIEWED_AUTHOR_ITEMS - 1)
        .fetch_one(&self.pool)
        .await?;
        Ok(floor.map_or(0, |floor| u64::try_from(floor).unwrap_or(0)))
    }

    /// Delete the content of `author` as an unfollow does (`delete_author_content`),
    /// unless `author` is `me`, followed by `me`, recorded as viewed
    /// (`record_viewed_author`), or blocked: a block hides what is stored of a user, and
    /// only `delete_blocked_user_content` deletes it. The check and the deletion are one write transaction, so
    /// a follow or view recorded meanwhile keeps the content. Returns the number of
    /// posts deleted.
    pub async fn delete_content_unless_kept(
        &self,
        me: &Pubkey,
        author: &Pubkey,
    ) -> Result<u64, AppError> {
        const KEPT: &str = "SELECT EXISTS (SELECT 1 FROM social_graph
                 WHERE follower=?1 AND followee=?2 AND state='active'
                   AND followed_at IS NOT NULL)
             OR EXISTS (SELECT 1 FROM viewed_authors WHERE pubkey=?2)
             OR EXISTS (SELECT 1 FROM moderation
                 WHERE pubkey=?2 AND kind='block' AND state='active')";
        if author == me {
            return Ok(0);
        }
        // Read first: the content is nearly always kept, and then no write lock is taken.
        let kept: bool = sqlx::query_scalar(KEPT)
            .bind(me)
            .bind(author)
            .fetch_one(&self.pool)
            .await?;
        if kept {
            return Ok(0);
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let kept: bool = sqlx::query_scalar(KEPT)
            .bind(me)
            .bind(author)
            .fetch_one(&mut *tx)
            .await?;
        if kept {
            return Ok(0);
        }
        let posts = Self::delete_author_content_in(&mut tx, author).await?;
        tx.commit().await?;
        Ok(posts)
    }

    /// Delete the content of every author whose posts, interactions or deletions are
    /// stored though `delete_content_unless_kept` would not keep them: what a sync, push
    /// or gossip message stored while the local user unfollowed its author, after the
    /// unfollow deleted the author's content. Returns the number of authors whose content
    /// was deleted.
    pub async fn prune_unkept_content(&self, me: &Pubkey) -> Result<u64, AppError> {
        let authors: Vec<Pubkey> = sqlx::query_scalar(
            "SELECT author FROM (
                 SELECT DISTINCT author FROM posts
                 UNION SELECT DISTINCT author FROM interactions
                 UNION SELECT DISTINCT author FROM post_tombstones
                 UNION SELECT DISTINCT author FROM interaction_tombstones
             )
             WHERE author != ?1
               AND author NOT IN (SELECT followee FROM social_graph
                     WHERE follower=?1 AND state='active' AND followed_at IS NOT NULL)
               AND author NOT IN (SELECT pubkey FROM viewed_authors)
               AND author NOT IN (SELECT pubkey FROM moderation
                     WHERE kind='block' AND state='active')",
        )
        .bind(me)
        .fetch_all(&self.pool)
        .await?;
        let mut pruned = 0;
        for author in &authors {
            self.delete_content_unless_kept(me, author).await?;
            pruned += 1;
        }
        Ok(pruned)
    }
}
