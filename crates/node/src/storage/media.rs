use crate::error::AppError;
use protocol::{BlobHash, Pubkey};

use super::Storage;

fn millis(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// The download time that marks a blob for removal (`mark_unreferenced_media_for_removal`).
/// It is below every time, so no retention keeps the blob.
const REMOVE: i64 = -1;

/// Whether a stored post, direct message or profile names the blob `value`, from the
/// index the database keeps of them (`media_refs`). The avatar of a blocked user does not
/// count: it is not shown.
const NAMED: &str = "EXISTS (SELECT 1 FROM media_refs
    WHERE media_refs.hash = value
      AND NOT (source = 'avatar' AND owner IN
          (SELECT pubkey FROM moderation WHERE kind='block' AND state='active')))";

impl Storage {
    /// Record that the blob `hash` is downloaded at `now`, before the download starts, so
    /// that a cleanup running meanwhile keeps it.
    pub async fn record_media_download(&self, hash: &BlobHash, now: u64) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO media_downloads (hash, downloaded_at) VALUES (?1, ?2)
             ON CONFLICT(hash) DO UPDATE SET downloaded_at = excluded.downloaded_at",
        )
        .bind(hash)
        .bind(millis(now))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record `hashes`, blobs in the store with no download time, as downloaded at `now`.
    /// A hash already recorded keeps its time.
    pub async fn backfill_media_downloads(
        &self,
        hashes: &[BlobHash],
        now: u64,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await?;
        for hash in hashes {
            sqlx::query(
                "INSERT INTO media_downloads (hash, downloaded_at) VALUES (?1, ?2)
                 ON CONFLICT(hash) DO NOTHING",
            )
            .bind(hash)
            .bind(millis(now))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Mark for removal those of `hashes` that no stored post, direct message or profile
    /// names: the next cleanup removes them, whatever the retention, unless they are kept
    /// whatever their age (`referenced_media`, the user's own files). The cleanup runs
    /// for the marks alone. A later download of a marked blob records its time again, so
    /// the blob is kept. Returns the number of blobs marked.
    pub(super) async fn mark_unreferenced_media_for_removal(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        hashes: &[String],
    ) -> Result<u64, AppError> {
        if hashes.is_empty() {
            return Ok(0);
        }
        let sql = format!(
            "INSERT INTO media_downloads (hash, downloaded_at)
             SELECT value, {REMOVE} FROM json_each(?1) WHERE NOT {NAMED}
             ON CONFLICT(hash) DO UPDATE SET downloaded_at = excluded.downloaded_at"
        );
        let result = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(serde_json::to_string(hashes)?)
            .execute(&mut **tx)
            .await?;
        Ok(result.rows_affected())
    }

    /// `mark_unreferenced_media_for_removal` in a transaction of its own.
    pub async fn mark_media_for_removal(&self, hashes: &[BlobHash]) -> Result<u64, AppError> {
        let hashes: Vec<String> = hashes.iter().map(ToString::to_string).collect();
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let marked = Self::mark_unreferenced_media_for_removal(&mut tx, &hashes).await?;
        tx.commit().await?;
        Ok(marked)
    }

    /// Whether a blob is marked for removal.
    pub async fn has_media_to_remove(&self) -> Result<bool, AppError> {
        let marked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM media_downloads WHERE downloaded_at < 0)",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(marked)
    }

    /// The blobs marked for removal.
    pub async fn media_removal_marks(&self) -> Result<Vec<BlobHash>, AppError> {
        let hashes = sqlx::query_scalar("SELECT hash FROM media_downloads WHERE downloaded_at < 0")
            .fetch_all(&self.pool)
            .await?;
        Ok(hashes)
    }

    /// Forget the removal marks of `hashes`, which a cleanup read before it planned and
    /// then removed. A mark made since stays for the next cleanup: its blob may have been
    /// kept as a download.
    pub async fn forget_media_removals(&self, hashes: &[BlobHash]) -> Result<u64, AppError> {
        if hashes.is_empty() {
            return Ok(0);
        }
        let result = sqlx::query(
            "DELETE FROM media_downloads
             WHERE downloaded_at < 0 AND hash IN (SELECT value FROM json_each(?1))",
        )
        .bind(serde_json::to_string(hashes)?)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// The blobs kept whatever their age: the media of the posts of `me`, of bookmarked
    /// posts and of the direct messages `me` sent, with their videos' posters, and the
    /// avatar of `me`.
    pub async fn referenced_media(&self, me: &Pubkey) -> Result<Vec<BlobHash>, AppError> {
        let hashes: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT json_extract(media.value, '$.hash')
             FROM posts, json_each(posts.media_json) AS media
             WHERE posts.author = ?1
                OR posts.id IN (SELECT post_id FROM bookmarks WHERE state = 'active')
             UNION
             SELECT json_extract(media.value, '$.poster.hash')
             FROM posts, json_each(posts.media_json) AS media
             WHERE posts.author = ?1
                OR posts.id IN (SELECT post_id FROM bookmarks WHERE state = 'active')
             UNION
             SELECT media_refs.hash FROM media_refs
             JOIN dm_messages ON dm_messages.id = media_refs.owner
             WHERE media_refs.source = 'dm' AND dm_messages.from_pubkey = ?1
             UNION
             SELECT avatar_hash FROM profiles WHERE pubkey = ?1",
        )
        .bind(me)
        .fetch_all(&self.pool)
        .await?;
        // Stored content was checked when it was received; a value that does not parse
        // names no blob that could be kept.
        Ok(hashes
            .into_iter()
            .flatten()
            .filter_map(|hash| hash.parse().ok())
            .collect())
    }

    /// The blobs recorded as downloaded, at `since` or later, or ever (`None`).
    pub async fn media_downloaded_since(
        &self,
        since: Option<u64>,
    ) -> Result<Vec<BlobHash>, AppError> {
        let hashes =
            sqlx::query_scalar("SELECT hash FROM media_downloads WHERE downloaded_at >= ?1")
                .bind(millis(since.unwrap_or(0)))
                .fetch_all(&self.pool)
                .await?;
        Ok(hashes)
    }

    /// Forget the downloads recorded before `cutoff`, once their blobs are removed. Removal
    /// marks are left for `forget_media_removals`: one made after the cleanup read the
    /// marks belongs to the next cleanup.
    pub async fn forget_media_downloads_before(&self, cutoff: u64) -> Result<u64, AppError> {
        let result = sqlx::query(
            "DELETE FROM media_downloads WHERE downloaded_at >= 0 AND downloaded_at < ?1",
        )
        .bind(millis(cutoff))
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}
