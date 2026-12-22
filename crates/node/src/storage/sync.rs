use crate::error::AppError;
use protocol::{Id, MAX_SYNC_TOMBSTONES, Post, PostTombstone, Pubkey, Signature};

use super::Storage;
use super::posts::POST_COLUMNS;

/// Number of rows `apply_post_tombstones` changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TombstoneOutcome {
    /// Post rows deleted.
    pub posts_removed: u64,
    /// Tombstone rows inserted (a tombstone that was already stored is not counted).
    pub tombstones_added: u64,
    /// Post rows that stayed under a tombstone inserted now.
    pub posts_kept: u64,
}

/// SQL condition on a row of `posts`: no tombstone names it. A post under a tombstone is
/// one the user chose to keep (`Storage::apply_post_tombstones`): it is shown, and it is
/// not counted, listed or sent in a sync, as its author no longer has it.
/// Deletes the post `(?1, ?2)` if it is a repost: it quotes a post and adds nothing
/// (`posts::IS_PURE_REPOST`).
const DELETE_REPOST: &str = "DELETE FROM posts
     WHERE author=?1 AND id=?2 AND quote_of IS NOT NULL AND content='' AND media_json='[]'";

pub(super) const NOT_DELETED: &str = "NOT EXISTS (SELECT 1 FROM post_tombstones
     WHERE post_tombstones.author=posts.author AND post_tombstones.id=posts.id)";

impl Storage {
    // ---- Post tombstones ----

    /// Store signed deletions of posts by `author` and delete the posts they identify,
    /// or with `keep` leave those posts stored, except reposts: a tombstone is stored
    /// either way, so the post is not stored again and the deletion is passed on, and a
    /// post under a tombstone is left out of every sync (`NOT_DELETED`). The caller
    /// never keeps the posts of the local user.
    ///
    /// The caller has verified each signature with `verify_delete_post_signature`; entries
    /// whose `author` differs from the argument are skipped.
    /// Tombstone insert, post delete, the delete of the post's notifications and the
    /// marking for removal of the media nothing stored names any more
    /// (`mark_unreferenced_media_for_removal`) run in one write transaction.
    pub async fn apply_post_tombstones(
        &self,
        author: &Pubkey,
        tombstones: &[PostTombstone],
        now: u64,
        keep: bool,
    ) -> Result<TombstoneOutcome, AppError> {
        let mut outcome = TombstoneOutcome::default();
        if tombstones.is_empty() {
            return Ok(outcome);
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut media = Vec::new();
        for tombstone in tombstones.iter().filter(|t| t.author == *author) {
            let inserted = sqlx::query(
                "INSERT OR IGNORE INTO post_tombstones (author, id, signature, deleted_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .bind(author)
            .bind(&tombstone.id)
            .bind(&tombstone.signature)
            .bind(now as i64)
            .execute(&mut *tx)
            .await?;
            outcome.tombstones_added += inserted.rows_affected();

            if !keep {
                media.extend(Self::post_media(&mut tx, author, &tombstone.id).await?);
            }
            // An undone repost has nothing of its own to keep.
            let sql = if keep {
                DELETE_REPOST
            } else {
                "DELETE FROM posts WHERE author=?1 AND id=?2"
            };
            let removed = sqlx::query(sql)
                .bind(author)
                .bind(&tombstone.id)
                .execute(&mut *tx)
                .await?;
            if keep && removed.rows_affected() == 0 && inserted.rows_affected() > 0 {
                let stored: bool =
                    sqlx::query_scalar("SELECT COUNT(*) > 0 FROM posts WHERE author=?1 AND id=?2")
                        .bind(author)
                        .bind(&tombstone.id)
                        .fetch_one(&mut *tx)
                        .await?;
                outcome.posts_kept += u64::from(stored);
            }
            if removed.rows_affected() > 0 {
                outcome.posts_removed += removed.rows_affected();
                Self::delete_post_dependents(&mut tx, &tombstone.id).await?;
            }
        }
        Self::mark_unreferenced_media_for_removal(&mut tx, &media).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Store the signed deletion of the own post `(author, id)` in `tx`.
    pub(super) async fn insert_post_tombstone(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        author: &Pubkey,
        id: &Id,
        signature: &Signature,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT OR IGNORE INTO post_tombstones (author, id, signature, deleted_at)
             VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(author)
        .bind(id)
        .bind(signature)
        .bind(protocol::now_millis() as i64)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn is_post_tombstoned(&self, author: &Pubkey, id: &Id) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM post_tombstones WHERE author=?1 AND id=?2",
        )
        .bind(author)
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Which of `ids` of `author`'s posts have a stored tombstone.
    pub async fn stored_post_tombstones(
        &self,
        author: &Pubkey,
        ids: &[Id],
    ) -> Result<std::collections::HashSet<Id>, AppError> {
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let stored: Vec<Id> = sqlx::query_scalar(
            "SELECT t.id FROM post_tombstones t
             WHERE t.author = ?1 AND t.id IN (SELECT value FROM json_each(?2))",
        )
        .bind(author)
        .bind(serde_json::to_string(ids)?)
        .fetch_all(&self.pool)
        .await?;
        Ok(stored.into_iter().collect())
    }

    pub async fn count_post_tombstones(&self, author: &Pubkey) -> Result<u64, AppError> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM post_tombstones WHERE author=?1")
            .bind(author)
            .fetch_one(&self.pool)
            .await?;
        Ok(count as u64)
    }

    /// The tombstones stored for `author`, newest `deleted_at` first, at most `limit`.
    pub async fn get_post_tombstones(
        &self,
        author: &Pubkey,
        limit: usize,
    ) -> Result<Vec<PostTombstone>, AppError> {
        let rows: Vec<(Id, Signature)> = sqlx::query_as(
            "SELECT id, signature FROM post_tombstones WHERE author=?1
             ORDER BY deleted_at DESC, id ASC LIMIT ?2",
        )
        .bind(author)
        .bind(limit.min(MAX_SYNC_TOMBSTONES) as i64)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, signature)| PostTombstone {
                id,
                author: author.clone(),
                signature,
            })
            .collect())
    }

    /// Delete the post `(author, id)` and its notifications if a tombstone exists for it.
    /// Returns `true` if a post row was deleted.
    ///
    /// Called after an insert to cover a tombstone that was stored between the tombstone
    /// check and the insert.
    pub async fn remove_post_if_tombstoned(
        &self,
        author: &Pubkey,
        id: &Id,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let removed = sqlx::query(
            "DELETE FROM posts WHERE author=?1 AND id=?2
             AND EXISTS (SELECT 1 FROM post_tombstones WHERE author=?1 AND id=?2)",
        )
        .bind(author)
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        if removed {
            sqlx::query("DELETE FROM notifications WHERE post_id=?1 OR target_post_id=?1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(removed)
    }

    // ---- Interaction tombstones ----

    /// Store a verified deletion of the interaction `(author, id)`. The caller deletes the
    /// interaction row afterwards; once the tombstone exists the row is not stored again.
    pub async fn record_interaction_tombstone(
        &self,
        author: &Pubkey,
        id: &Id,
        now: u64,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT OR IGNORE INTO interaction_tombstones (author, id, deleted_at)
             VALUES (?1, ?2, ?3)",
        )
        .bind(author)
        .bind(id)
        .bind(now as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Apply a verified deletion of the interaction `(author, id)`: store its tombstone,
    /// then delete the interaction and its "like" notification. The tombstone is stored
    /// first, so an interaction that arrives during the call is not stored again.
    /// Returns `true` if an interaction row was deleted.
    pub async fn apply_interaction_deletion(
        &self,
        author: &Pubkey,
        id: &Id,
        now: u64,
    ) -> Result<bool, AppError> {
        self.record_interaction_tombstone(author, id, now).await?;
        self.delete_interaction(id, author).await
    }

    pub async fn is_interaction_tombstoned(
        &self,
        author: &Pubkey,
        id: &Id,
    ) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM interaction_tombstones WHERE author=?1 AND id=?2",
        )
        .bind(author)
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Ids of the interaction tombstones stored for `author`, newest `deleted_at` first,
    /// at most `limit`.
    pub async fn get_interaction_tombstone_ids(
        &self,
        author: &Pubkey,
        limit: usize,
    ) -> Result<Vec<Id>, AppError> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM interaction_tombstones WHERE author=?1
             ORDER BY deleted_at DESC, id ASC LIMIT ?2",
        )
        .bind(author)
        .bind(limit.min(MAX_SYNC_TOMBSTONES) as i64)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Delete the interaction `(author, id)` if a tombstone exists for it.
    /// Returns `true` if a row was deleted.
    pub async fn remove_interaction_if_tombstoned(
        &self,
        author: &Pubkey,
        id: &Id,
    ) -> Result<bool, AppError> {
        let result = sqlx::query(
            "DELETE FROM interactions WHERE author=?1 AND id=?2
             AND EXISTS (SELECT 1 FROM interaction_tombstones WHERE author=?1 AND id=?2)",
        )
        .bind(author)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    // ---- Queries of the sync protocol ----

    /// True if a post row `(author, id)` exists.
    pub async fn has_post(&self, author: &Pubkey, id: &Id) -> Result<bool, AppError> {
        let exists: bool =
            sqlx::query_scalar("SELECT COUNT(*) > 0 FROM posts WHERE author=?1 AND id=?2")
                .bind(author)
                .bind(id)
                .fetch_one(&self.pool)
                .await?;
        Ok(exists)
    }

    /// `(id, timestamp)` of every post by `author`, ordered by `(timestamp, id)` ascending,
    /// without the posts kept after their deletion (`NOT_DELETED`).
    pub async fn get_post_ids_with_timestamps(
        &self,
        author: &Pubkey,
    ) -> Result<Vec<(Id, u64)>, AppError> {
        let sql = format!(
            "SELECT id, timestamp FROM posts WHERE author=?1 AND {NOT_DELETED}
             ORDER BY timestamp ASC, id ASC"
        );
        let rows: Vec<(Id, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, timestamp)| (id, timestamp as u64))
            .collect())
    }

    /// Ids of the posts by `author` that are not in `known_ids`, ordered by
    /// `(timestamp, id)` ascending, without the posts kept after their deletion.
    ///
    /// `known_ids` is loaded into a temporary table with one statement on one connection.
    /// The surrounding transaction is rolled back at the end (and when the future is
    /// dropped), which removes the temporary table from the pooled connection.
    pub async fn get_missing_post_ids(
        &self,
        author: &Pubkey,
        known_ids: &[Id],
    ) -> Result<Vec<Id>, AppError> {
        let known_json = serde_json::to_string(known_ids)?;
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "CREATE TEMP TABLE IF NOT EXISTS sync_known_ids (id TEXT PRIMARY KEY) WITHOUT ROWID",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM sync_known_ids")
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT OR IGNORE INTO sync_known_ids (id) SELECT value FROM json_each(?1)")
            .bind(&known_json)
            .execute(&mut *tx)
            .await?;
        let sql = format!(
            "SELECT id FROM posts
             WHERE author=?1 AND id NOT IN (SELECT id FROM sync_known_ids) AND {NOT_DELETED}
             ORDER BY timestamp ASC, id ASC"
        );
        let missing: Vec<Id> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .fetch_all(&mut *tx)
            .await?;
        tx.rollback().await?;
        Ok(missing)
    }

    /// The posts `(author, id)` for each id in `ids`, ordered by `(timestamp, id)` ascending.
    /// Ids without a row, and of posts kept after their deletion, are omitted.
    pub async fn get_posts_by_ids(
        &self,
        author: &Pubkey,
        ids: &[Id],
    ) -> Result<Vec<Post>, AppError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids_json = serde_json::to_string(ids)?;
        let sql = format!(
            "SELECT {POST_COLUMNS} FROM posts
             WHERE author=?1 AND id IN (SELECT value FROM json_each(?2)) AND {NOT_DELETED}
             ORDER BY timestamp ASC, id ASC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(&ids_json)
            .fetch_all(&self.pool)
            .await?;
        Self::rows_to_posts(&rows)
    }

    /// Delete the interactions by `author` with a timestamp at or after `since` whose id
    /// is not in `keep_ids`. Returns the number of deleted rows.
    pub async fn delete_interactions_not_in(
        &self,
        author: &Pubkey,
        since: u64,
        keep_ids: &[Id],
    ) -> Result<u64, AppError> {
        let keep_json = serde_json::to_string(keep_ids)?;
        let result = sqlx::query(
            "DELETE FROM interactions
             WHERE author=?1 AND timestamp >= ?3 AND id NOT IN (SELECT value FROM json_each(?2))",
        )
        .bind(author)
        .bind(&keep_json)
        .bind(i64::try_from(since).unwrap_or(i64::MAX))
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::test_util::*;
    use protocol::{Interaction, InteractionKind};

    async fn storage() -> Storage {
        Storage::open_in_memory().await.expect("open in-memory db")
    }

    fn post(id: &Id, author: &Pubkey, timestamp: u64) -> Post {
        Post {
            id: id.clone(),
            author: author.clone(),
            content: format!("content of {id}"),
            timestamp,
            media: vec![],
            reply_to: None,
            reply_to_author: None,
            quote_of: None,
            quote_of_author: None,
            signature: sig(),
        }
    }

    /// A tombstone whose signature starts with the bytes of `id`.
    fn tombstone(id: &Id, author: &Pubkey) -> PostTombstone {
        let mut signature = [0u8; Signature::LEN];
        signature[..Id::LEN].copy_from_slice(id.as_bytes());
        PostTombstone {
            id: id.clone(),
            author: author.clone(),
            signature: Signature::from(signature),
        }
    }

    fn like(id: &Id, author: &Pubkey, target: &Id, timestamp: u64) -> Interaction {
        Interaction {
            id: id.clone(),
            author: author.clone(),
            kind: InteractionKind::Like,
            target_post_id: target.clone(),
            target_author: pk("target_author"),
            timestamp,
            signature: sig(),
        }
    }

    #[tokio::test]
    async fn a_kept_post_stays_stored_and_out_of_every_sync() {
        let s = storage().await;
        s.insert_post(&post(&id("p1"), &pk("a"), 1)).await.unwrap();
        s.insert_post(&post(&id("p2"), &pk("a"), 2)).await.unwrap();
        s.save_interaction(&like(&id("l1"), &pk("b"), &id("p2"), 3))
            .await
            .unwrap();

        // "p3" is not stored: its tombstone is, and nothing is kept for it.
        let deletions = [
            tombstone(&id("p2"), &pk("a")),
            tombstone(&id("p3"), &pk("a")),
        ];
        let outcome = s
            .apply_post_tombstones(&pk("a"), &deletions, 100, true)
            .await
            .unwrap();
        assert_eq!(
            outcome,
            TombstoneOutcome {
                posts_removed: 0,
                tombstones_added: 2,
                posts_kept: 1,
            }
        );
        assert!(s.has_post(&pk("a"), &id("p2")).await.unwrap());
        assert!(s.is_post_kept(&id("p2")).await.unwrap());
        assert!(!s.is_post_kept(&id("p1")).await.unwrap());
        assert!(!s.is_post_kept(&id("p3")).await.unwrap());
        assert_eq!(
            s.get_interactions_paged(&pk("b"), 10, None)
                .await
                .unwrap()
                .len(),
            1
        );

        // A sync counts, lists and sends only the post its author still has.
        assert_eq!(s.count_posts_by_author(&pk("a")).await.unwrap(), 1);
        assert_eq!(s.newest_post_timestamp(&pk("a")).await.unwrap(), 1);
        assert_eq!(s.count_posts_after(&pk("a"), 0).await.unwrap(), 1);
        assert_eq!(
            s.get_post_ids_by_author(&pk("a")).await.unwrap(),
            [id("p1")]
        );
        assert_eq!(
            s.get_post_ids_with_timestamps(&pk("a")).await.unwrap(),
            [(id("p1"), 1)]
        );
        assert_eq!(
            s.get_missing_post_ids(&pk("a"), &[]).await.unwrap(),
            [id("p1")]
        );
        let sent = s
            .get_posts_by_ids(&pk("a"), &[id("p1"), id("p2")])
            .await
            .unwrap();
        assert_eq!(
            sent.iter().map(|p| p.id.clone()).collect::<Vec<_>>(),
            [id("p1")]
        );

        // The same deletion again keeps nothing new.
        let outcome = s
            .apply_post_tombstones(&pk("a"), &deletions, 200, true)
            .await
            .unwrap();
        assert_eq!(outcome, TombstoneOutcome::default());

        // Only a kept post is removed, with the like that targets it; its tombstone stays.
        assert_eq!(s.delete_kept_posts(Some(&id("p1"))).await.unwrap(), 0);
        assert_eq!(s.delete_kept_posts(None).await.unwrap(), 1);
        assert!(s.has_post(&pk("a"), &id("p1")).await.unwrap());
        assert!(!s.has_post(&pk("a"), &id("p2")).await.unwrap());
        assert!(
            s.get_interactions_paged(&pk("b"), 10, None)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(s.count_post_tombstones(&pk("a")).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn an_undone_repost_is_not_kept() {
        let s = storage().await;
        let mut repost = post(&id("r1"), &pk("a"), 1);
        repost.content = String::new();
        repost.quote_of = Some(id("p1"));
        repost.quote_of_author = Some(pk("b"));
        s.insert_post(&repost).await.unwrap();

        let outcome = s
            .apply_post_tombstones(&pk("a"), &[tombstone(&id("r1"), &pk("a"))], 100, true)
            .await
            .unwrap();
        assert_eq!((outcome.posts_removed, outcome.posts_kept), (1, 0));
        assert!(!s.has_post(&pk("a"), &id("r1")).await.unwrap());
    }

    #[tokio::test]
    async fn a_deletion_applied_without_keeping_removes_a_kept_post() {
        let s = storage().await;
        s.insert_post(&post(&id("p1"), &pk("a"), 1)).await.unwrap();
        let deletion = [tombstone(&id("p1"), &pk("a"))];
        s.apply_post_tombstones(&pk("a"), &deletion, 100, true)
            .await
            .unwrap();
        let outcome = s
            .apply_post_tombstones(&pk("a"), &deletion, 200, false)
            .await
            .unwrap();
        assert_eq!(outcome.posts_removed, 1);
        assert!(!s.has_post(&pk("a"), &id("p1")).await.unwrap());
    }

    #[tokio::test]
    async fn post_tombstone_deletes_only_the_authors_post() {
        let s = storage().await;
        s.insert_post(&post(&id("p1"), &pk("a"), 1)).await.unwrap();
        s.insert_post(&post(&id("p1"), &pk("b"), 1)).await.unwrap();
        s.insert_notification("mention", &pk("a"), None, Some(&id("p1")), 1)
            .await
            .unwrap();

        let outcome = s
            .apply_post_tombstones(&pk("a"), &[tombstone(&id("p1"), &pk("a"))], 100, false)
            .await
            .unwrap();
        assert_eq!(outcome.posts_removed, 1);
        assert_eq!(outcome.tombstones_added, 1);
        assert!(!s.has_post(&pk("a"), &id("p1")).await.unwrap());
        assert!(s.has_post(&pk("b"), &id("p1")).await.unwrap());
        assert!(s.is_post_tombstoned(&pk("a"), &id("p1")).await.unwrap());
        assert!(!s.is_post_tombstoned(&pk("b"), &id("p1")).await.unwrap());
        assert_eq!(s.get_unread_notification_count().await.unwrap(), 0);

        // Applying the same tombstone again changes nothing.
        let outcome = s
            .apply_post_tombstones(&pk("a"), &[tombstone(&id("p1"), &pk("a"))], 200, false)
            .await
            .unwrap();
        assert_eq!(outcome, TombstoneOutcome::default());
        assert_eq!(s.count_post_tombstones(&pk("a")).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn post_tombstone_of_another_author_is_skipped() {
        let s = storage().await;
        s.insert_post(&post(&id("p1"), &pk("b"), 1)).await.unwrap();
        let outcome = s
            .apply_post_tombstones(&pk("a"), &[tombstone(&id("p1"), &pk("b"))], 100, false)
            .await
            .unwrap();
        assert_eq!(outcome, TombstoneOutcome::default());
        assert!(s.has_post(&pk("b"), &id("p1")).await.unwrap());
        assert_eq!(s.count_post_tombstones(&pk("a")).await.unwrap(), 0);
        assert_eq!(s.count_post_tombstones(&pk("b")).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn the_stored_tombstones_among_ids_are_found() {
        let s = storage().await;
        s.apply_post_tombstones(&pk("a"), &[tombstone(&id("p1"), &pk("a"))], 100, false)
            .await
            .unwrap();
        let ids = [id("p1"), id("p2")];
        let stored = s.stored_post_tombstones(&pk("a"), &ids).await.unwrap();
        assert_eq!(stored, [id("p1")].into_iter().collect());
        // Another author's id is not theirs.
        assert!(
            s.stored_post_tombstones(&pk("b"), &ids)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn post_tombstones_are_listed_newest_first_with_signature() {
        let s = storage().await;
        s.apply_post_tombstones(&pk("a"), &[tombstone(&id("p1"), &pk("a"))], 100, false)
            .await
            .unwrap();
        s.apply_post_tombstones(&pk("a"), &[tombstone(&id("p2"), &pk("a"))], 300, false)
            .await
            .unwrap();
        s.apply_post_tombstones(&pk("a"), &[tombstone(&id("p3"), &pk("a"))], 200, false)
            .await
            .unwrap();

        let listed = s.get_post_tombstones(&pk("a"), 10).await.unwrap();
        let ids: Vec<&Id> = listed.iter().map(|t| &t.id).collect();
        assert_eq!(ids, vec![&id("p2"), &id("p3"), &id("p1")]);
        assert_eq!(
            listed[0].signature,
            tombstone(&id("p2"), &pk("a")).signature
        );
        assert_eq!(listed[0].author, pk("a"));
        assert_eq!(s.get_post_tombstones(&pk("a"), 2).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn remove_post_if_tombstoned_requires_a_tombstone() {
        let s = storage().await;
        s.insert_post(&post(&id("p1"), &pk("a"), 1)).await.unwrap();
        assert!(
            !s.remove_post_if_tombstoned(&pk("a"), &id("p1"))
                .await
                .unwrap()
        );
        assert!(s.has_post(&pk("a"), &id("p1")).await.unwrap());

        s.apply_post_tombstones(&pk("a"), &[tombstone(&id("p1"), &pk("a"))], 100, false)
            .await
            .unwrap();
        // The original post arrives again and is inserted by a writer that read the
        // tombstone table before the tombstone was stored.
        s.insert_post(&post(&id("p1"), &pk("a"), 1)).await.unwrap();
        assert!(
            s.remove_post_if_tombstoned(&pk("a"), &id("p1"))
                .await
                .unwrap()
        );
        assert!(!s.has_post(&pk("a"), &id("p1")).await.unwrap());
    }

    #[tokio::test]
    async fn interaction_tombstone_blocks_and_removes_the_interaction() {
        let s = storage().await;
        s.save_interaction(&like(&id("i1"), &pk("a"), &id("p1"), 1))
            .await
            .unwrap();
        assert!(
            !s.is_interaction_tombstoned(&pk("a"), &id("i1"))
                .await
                .unwrap()
        );
        assert!(
            !s.remove_interaction_if_tombstoned(&pk("a"), &id("i1"))
                .await
                .unwrap()
        );

        s.record_interaction_tombstone(&pk("a"), &id("i1"), 100)
            .await
            .unwrap();
        assert!(
            s.is_interaction_tombstoned(&pk("a"), &id("i1"))
                .await
                .unwrap()
        );
        assert!(
            !s.is_interaction_tombstoned(&pk("b"), &id("i1"))
                .await
                .unwrap()
        );
        assert!(
            s.remove_interaction_if_tombstoned(&pk("a"), &id("i1"))
                .await
                .unwrap()
        );
        assert_eq!(s.count_interactions_by_author(&pk("a")).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn missing_post_ids_are_computed_against_the_known_list() {
        let s = storage().await;
        s.insert_post(&post(&id("p1"), &pk("a"), 300))
            .await
            .unwrap();
        s.insert_post(&post(&id("p2"), &pk("a"), 100))
            .await
            .unwrap();
        s.insert_post(&post(&id("p3"), &pk("a"), 200))
            .await
            .unwrap();
        s.insert_post(&post(&id("p4"), &pk("b"), 50)).await.unwrap();

        let known = vec![id("p3"), id("unknown")];
        let missing = s.get_missing_post_ids(&pk("a"), &known).await.unwrap();
        assert_eq!(missing, vec![id("p2"), id("p1")]); // (timestamp, id) ascending

        // The temporary table of the first call does not affect the second call on the
        // same pooled connection.
        let missing = s.get_missing_post_ids(&pk("a"), &[]).await.unwrap();
        assert_eq!(missing, vec![id("p2"), id("p3"), id("p1")]);
        let missing = s
            .get_missing_post_ids(&pk("a"), &[id("p1"), id("p2"), id("p3")])
            .await
            .unwrap();
        assert!(missing.is_empty());
    }

    #[tokio::test]
    async fn posts_by_ids_returns_only_the_authors_rows_in_order() {
        let s = storage().await;
        s.insert_post(&post(&id("p1"), &pk("a"), 300))
            .await
            .unwrap();
        s.insert_post(&post(&id("p2"), &pk("a"), 100))
            .await
            .unwrap();
        s.insert_post(&post(&id("p2"), &pk("b"), 100))
            .await
            .unwrap();

        let ids = vec![id("p1"), id("p2"), id("absent")];
        let posts = s.get_posts_by_ids(&pk("a"), &ids).await.unwrap();
        let got: Vec<(Pubkey, Id)> = posts
            .iter()
            .map(|p| (p.author.clone(), p.id.clone()))
            .collect();
        assert_eq!(got, vec![(pk("a"), id("p2")), (pk("a"), id("p1"))]);
        assert!(s.get_posts_by_ids(&pk("a"), &[]).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn post_ids_with_timestamps_are_ordered() {
        let s = storage().await;
        s.insert_post(&post(&id("pb"), &pk("a"), 100))
            .await
            .unwrap();
        s.insert_post(&post(&id("pa"), &pk("a"), 100))
            .await
            .unwrap();
        s.insert_post(&post(&id("pc"), &pk("a"), 50)).await.unwrap();
        assert_eq!(
            s.get_post_ids_with_timestamps(&pk("a")).await.unwrap(),
            vec![(id("pc"), 50), (id("pa"), 100), (id("pb"), 100)]
        );
    }

    #[tokio::test]
    async fn interactions_not_in_the_kept_set_are_deleted_for_one_author() {
        let s = storage().await;
        s.save_interaction(&like(&id("i1"), &pk("a"), &id("p1"), 1))
            .await
            .unwrap();
        s.save_interaction(&like(&id("i2"), &pk("a"), &id("p2"), 2))
            .await
            .unwrap();
        s.save_interaction(&like(&id("i3"), &pk("b"), &id("p1"), 3))
            .await
            .unwrap();

        // Only those at or after `since` were sent: the older one stays.
        s.save_interaction(&like(&id("i0"), &pk("a"), &id("p0"), 0))
            .await
            .unwrap();
        let removed = s
            .delete_interactions_not_in(&pk("a"), 1, &[id("i2")])
            .await
            .unwrap();
        assert_eq!(removed, 1);
        assert_eq!(s.count_interactions_by_author(&pk("a")).await.unwrap(), 2);
        assert_eq!(s.count_interactions_by_author(&pk("b")).await.unwrap(), 1);
        assert_eq!(
            s.delete_interactions_not_in(&pk("a"), 0, &[id("i2")])
                .await
                .unwrap(),
            1
        );
    }
}
