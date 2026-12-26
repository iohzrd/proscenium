use crate::error::AppError;
use crate::types::PostCounts;
use protocol::{Id, Interaction, InteractionKind, Pubkey};
use sqlx::Row;

use super::posts::IS_PURE_REPOST;
use super::sync::NOT_DELETED;
use super::{Storage, page_limit, sql_timestamp};

const INTERACTION_COLUMNS: &str =
    "id, author, kind, target_post_id, target_author, timestamp, signature";

impl Storage {
    fn row_to_interaction(row: &sqlx::sqlite::SqliteRow) -> Result<Interaction, AppError> {
        let kind_str: String = row.get(2);
        let kind = match kind_str.to_lowercase().as_str() {
            "like" => InteractionKind::Like,
            other => {
                return Err(AppError::Other(format!(
                    "unknown interaction kind: {other}"
                )));
            }
        };
        Ok(Interaction {
            id: row.get(0),
            author: row.get(1),
            kind,
            target_post_id: row.get(3),
            target_author: row.get(4),
            timestamp: row.get::<i64, _>(5) as u64,
            signature: row.get(6),
        })
    }

    /// Insert an interaction. Returns `false` if a row with the same `(author, id)` or the
    /// same `(author, kind, target_post_id)` is already stored, or its author is blocked,
    /// as `insert_post` does.
    pub async fn save_interaction(&self, interaction: &Interaction) -> Result<bool, AppError> {
        let kind_str = match interaction.kind {
            InteractionKind::Like => "Like",
        };
        let result = sqlx::query(
            "INSERT OR IGNORE INTO interactions (id, author, kind, target_post_id, target_author, timestamp, signature)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7
             WHERE NOT EXISTS (SELECT 1 FROM moderation
                 WHERE pubkey=?2 AND kind='block' AND state='active')",
        )
        .bind(&interaction.id)
        .bind(&interaction.author)
        .bind(kind_str)
        .bind(&interaction.target_post_id)
        .bind(&interaction.target_author)
        .bind(interaction.timestamp as i64)
        .bind(&interaction.signature)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Return the interaction of `author` with the given kind that targets `target_post_id`.
    /// The unique index on `(author, kind, target_post_id)` allows at most one.
    pub async fn get_interaction_by_target(
        &self,
        author: &Pubkey,
        kind: &str,
        target_post_id: &Id,
    ) -> Result<Option<Interaction>, AppError> {
        let sql = format!(
            "SELECT {INTERACTION_COLUMNS} FROM interactions
             WHERE author=?1 AND kind=?2 AND target_post_id=?3"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(kind)
            .bind(target_post_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(Self::row_to_interaction).transpose()
    }

    /// Delete the "like" notification that `actor`'s like of `target_post_id` created.
    async fn delete_like_notification(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        actor: &Pubkey,
        target_post_id: &Id,
    ) -> Result<(), AppError> {
        sqlx::query(
            "DELETE FROM notifications WHERE kind='like' AND actor=?1 AND target_post_id=?2",
        )
        .bind(actor)
        .bind(target_post_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Delete the interaction `(author, id)` and the "like" notification it created, in one
    /// transaction. Returns `false` if no such interaction is stored.
    pub async fn delete_interaction(&self, id: &Id, author: &Pubkey) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await?;
        let target: Option<Id> = sqlx::query_scalar(
            "DELETE FROM interactions WHERE id=?1 AND author=?2 RETURNING target_post_id",
        )
        .bind(id)
        .bind(author)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(target_post_id) = target else {
            return Ok(false);
        };
        Self::delete_like_notification(&mut tx, author, &target_post_id).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Delete the interaction of `author` with the given kind that targets `target_post_id`,
    /// and the "like" notification it created, in one transaction.
    /// Returns the id of the deleted interaction.
    pub async fn delete_interaction_by_target(
        &self,
        author: &Pubkey,
        kind: &str,
        target_post_id: &Id,
    ) -> Result<Option<Id>, AppError> {
        let mut tx = self.pool.begin().await?;
        let id: Option<Id> = sqlx::query_scalar(
            "DELETE FROM interactions WHERE author=?1 AND kind=?2 AND target_post_id=?3 RETURNING id",
        )
        .bind(author)
        .bind(kind)
        .bind(target_post_id)
        .fetch_optional(&mut *tx)
        .await?;
        if id.is_some() {
            Self::delete_like_notification(&mut tx, author, target_post_id).await?;
            tx.commit().await?;
        }
        Ok(id)
    }

    /// Counts for the post `target_post_id` as seen by `my_pubkey`.
    ///
    /// `reposts` counts every post that has `quote_of` set to the target (reposts and
    /// quotes). `reposted_by_me` is true only if `my_pubkey` has a repost without text and
    /// media; a quote does not set it.
    pub async fn get_post_counts(
        &self,
        my_pubkey: &Pubkey,
        target_post_id: &Id,
    ) -> Result<PostCounts, AppError> {
        let sql = format!(
            "SELECT
                (SELECT COUNT(*) FROM interactions WHERE target_post_id=?1 AND kind='Like') AS likes,
                (SELECT COUNT(*) FROM posts WHERE reply_to=?1) AS replies,
                (SELECT COUNT(*) FROM posts WHERE quote_of=?1) AS reposts,
                EXISTS(SELECT 1 FROM interactions WHERE author=?2 AND kind='Like' AND target_post_id=?1) AS liked_by_me,
                EXISTS(SELECT 1 FROM posts WHERE author=?2 AND quote_of=?1 AND {IS_PURE_REPOST}) AS reposted_by_me"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(target_post_id)
            .bind(my_pubkey)
            .fetch_one(&self.pool)
            .await?;
        Ok(PostCounts {
            likes: row.get::<i64, _>(0) as u32,
            replies: row.get::<i64, _>(1) as u32,
            reposts: row.get::<i64, _>(2) as u32,
            liked_by_me: row.get::<bool, _>(3),
            reposted_by_me: row.get::<bool, _>(4),
        })
    }

    /// What a post card shows of each post in `ids`, in one query: its counts, whether it is
    /// bookmarked, and whether it is a post kept after its author deleted it. Ids of posts
    /// that are not stored get zero counts. The order follows `ids`; a repeated id is
    /// returned once.
    pub async fn get_engagement(
        &self,
        my_pubkey: &Pubkey,
        ids: &[Id],
    ) -> Result<Vec<(Id, PostCounts, bool, bool)>, AppError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT t.value,
                (SELECT COUNT(*) FROM interactions WHERE target_post_id=t.value AND kind='Like'),
                (SELECT COUNT(*) FROM posts WHERE reply_to=t.value),
                (SELECT COUNT(*) FROM posts WHERE quote_of=t.value),
                EXISTS(SELECT 1 FROM interactions
                    WHERE author=?2 AND kind='Like' AND target_post_id=t.value),
                EXISTS(SELECT 1 FROM posts
                    WHERE author=?2 AND quote_of=t.value AND {IS_PURE_REPOST}),
                EXISTS(SELECT 1 FROM bookmarks WHERE post_id=t.value AND state='active'),
                EXISTS(SELECT 1 FROM posts WHERE id=t.value AND NOT ({NOT_DELETED}))
             FROM (SELECT value, MIN(key) AS first FROM json_each(?1) GROUP BY value) t
             ORDER BY t.first"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(serde_json::to_string(ids)?)
            .bind(my_pubkey)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .iter()
            .map(|row| {
                let counts = PostCounts {
                    likes: row.get::<i64, _>(1) as u32,
                    replies: row.get::<i64, _>(2) as u32,
                    reposts: row.get::<i64, _>(3) as u32,
                    liked_by_me: row.get::<bool, _>(4),
                    reposted_by_me: row.get::<bool, _>(5),
                };
                (row.get(0), counts, row.get(6), row.get(7))
            })
            .collect())
    }

    /// Delete the interactions of `author` and their deletions, within `tx`.
    pub(super) async fn delete_interactions_by_author_in(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        author: &Pubkey,
    ) -> Result<(), AppError> {
        for sql in [
            "DELETE FROM interactions WHERE author=?1",
            "DELETE FROM interaction_tombstones WHERE author=?1",
        ] {
            sqlx::query(sql).bind(author).execute(&mut **tx).await?;
        }
        Ok(())
    }

    pub async fn count_interactions_by_author(&self, author: &Pubkey) -> Result<u64, AppError> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM interactions WHERE author=?1")
            .bind(author)
            .fetch_one(&self.pool)
            .await?;
        Ok(count as u64)
    }

    pub async fn newest_interaction_timestamp(&self, author: &Pubkey) -> Result<u64, AppError> {
        let ts: Option<i64> =
            sqlx::query_scalar("SELECT MAX(timestamp) FROM interactions WHERE author=?1")
                .bind(author)
                .fetch_one(&self.pool)
                .await?;
        Ok(ts.unwrap_or(0) as u64)
    }

    pub async fn count_interactions_after(
        &self,
        author: &Pubkey,
        after_ts: u64,
    ) -> Result<u64, AppError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM interactions WHERE author=?1 AND timestamp > ?2",
        )
        .bind(author)
        .bind(sql_timestamp(after_ts))
        .fetch_one(&self.pool)
        .await?;
        Ok(count as u64)
    }

    /// Interactions of `author` with `timestamp > after_ts`, ordered by `(timestamp, id)`
    /// ascending, from after `cursor`, the timestamp and id of the last interaction of the
    /// previous page. At most `MAX_PAGE_SIZE` rows are returned per call.
    pub async fn get_interactions_after(
        &self,
        author: &Pubkey,
        after_ts: u64,
        limit: usize,
        cursor: Option<&(u64, Id)>,
    ) -> Result<Vec<Interaction>, AppError> {
        self.interactions_page(author, Some(after_ts), limit, cursor)
            .await
    }

    /// Interactions of `author` ordered by `(timestamp, id)` ascending, from after
    /// `cursor`, the timestamp and id of the last interaction of the previous page.
    /// At most `MAX_PAGE_SIZE` rows are returned per call.
    pub async fn get_interactions_paged(
        &self,
        author: &Pubkey,
        limit: usize,
        cursor: Option<&(u64, Id)>,
    ) -> Result<Vec<Interaction>, AppError> {
        self.interactions_page(author, None, limit, cursor).await
    }

    async fn interactions_page(
        &self,
        author: &Pubkey,
        after_ts: Option<u64>,
        limit: usize,
        cursor: Option<&(u64, Id)>,
    ) -> Result<Vec<Interaction>, AppError> {
        // Read from the (author, timestamp, id) index from the cursor on: no rows of the
        // previous pages are read again. The conditions are left out rather than written
        // as `?n IS NULL OR ...`, which SQLite cannot use the index for. A parameter the
        // text leaves out is bound all the same, below the highest one.
        let mut sql = format!("SELECT {INTERACTION_COLUMNS} FROM interactions WHERE author=?1");
        if after_ts.is_some() {
            sql.push_str(" AND timestamp > ?2");
        }
        if cursor.is_some() {
            sql.push_str(" AND (timestamp, id) > (?3, ?4)");
        }
        sql.push_str(" ORDER BY timestamp ASC, id ASC LIMIT ?5");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(after_ts.map(sql_timestamp))
            .bind(cursor.map(|(ts, _)| sql_timestamp(*ts)))
            .bind(cursor.map(|(_, id)| id))
            .bind(page_limit(limit))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(Self::row_to_interaction).collect()
    }
}
