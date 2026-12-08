use crate::error::AppError;
use protocol::{BlobHash, Pubkey};

use super::Storage;

fn millis(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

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

    /// The blobs kept whatever their age: the media of the posts of `me` and of
    /// bookmarked posts with their videos' posters, and the avatar of `me`.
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

    /// Forget the downloads recorded before `cutoff`, once their blobs are removed.
    pub async fn forget_media_downloads_before(&self, cutoff: u64) -> Result<u64, AppError> {
        let result = sqlx::query("DELETE FROM media_downloads WHERE downloaded_at < ?1")
            .bind(millis(cutoff))
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }
}
