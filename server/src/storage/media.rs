//! The media of stored posts and the avatars of registered users: which blobs are named,
//! which the server has fetched, and which it may serve.

use super::{PUBLIC_AUTHOR_JOIN, Storage, post_from_row, to_i64};
use protocol::{BlobHash, Id, Post, Pubkey, now_millis};
use std::collections::HashMap;

/// Condition on `media m`: a stored post or the profile of an active registration names
/// the blob.
const NAMED: &str = "(EXISTS (SELECT 1 FROM post_media pm WHERE pm.hash = m.hash)
    OR EXISTS (SELECT 1 FROM registrations r WHERE r.avatar_hash = m.hash AND r.is_active = 1))";

/// A blob to fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaJob {
    pub hash: BlobHash,
    /// A user who names the blob: an author of a post with it, or else the user whose
    /// avatar it is. Their devices are asked for it.
    pub owner: Pubkey,
    /// The post of `owner` that names the blob; `None` for an avatar.
    pub post: Option<Id>,
    pub attempts: i64,
}

/// What a user shows beside their posts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthorCard {
    pub display_name: Option<String>,
    /// The avatar, if the server has fetched it.
    pub avatar: Option<BlobHash>,
}

impl Storage {
    /// Create a pending row for every named blob that has none. Returns how many.
    pub async fn queue_named_media(&self) -> anyhow::Result<u64> {
        let now = to_i64(now_millis());
        let queued = sqlx::query(
            "INSERT OR IGNORE INTO media (hash, state, created_at)
             SELECT hash, 'pending', ?1 FROM post_media
             UNION
             SELECT avatar_hash, 'pending', ?1 FROM registrations
             WHERE is_active = 1 AND avatar_hash IS NOT NULL",
        )
        .bind(now)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(queued)
    }

    /// At most `limit` pending blobs whose time has come, longest waiting first.
    pub async fn due_media(&self, now: i64, limit: i64) -> anyhow::Result<Vec<MediaJob>> {
        type Row = (BlobHash, i64, Option<Pubkey>, Option<Id>, Option<Pubkey>);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT m.hash, m.attempts, pm.author, pm.post_id,
                    (SELECT r.pubkey FROM registrations r
                      WHERE r.avatar_hash = m.hash AND r.is_active = 1 LIMIT 1)
             FROM media m
             LEFT JOIN post_media pm ON pm.rowid = (
                 SELECT p.rowid FROM post_media p WHERE p.hash = m.hash LIMIT 1)
             WHERE m.state = 'pending' AND m.next_attempt_at <= ?1
             ORDER BY m.next_attempt_at, m.created_at, m.hash LIMIT ?2",
        )
        .bind(now)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(hash, attempts, author, post, avatar_of)| {
                let (owner, post) = match (author, avatar_of) {
                    (Some(author), _) => (author, post),
                    (None, Some(user)) => (user, None),
                    // Nothing names it any more; `take_unreferenced_media` removes it.
                    (None, None) => return None,
                };
                Some(MediaJob {
                    hash,
                    owner,
                    post,
                    attempts,
                })
            })
            .collect())
    }

    /// Bytes of all stored media.
    pub async fn media_bytes(&self) -> anyhow::Result<u64> {
        let bytes: i64 =
            sqlx::query_scalar("SELECT COALESCE(SUM(size), 0) FROM media WHERE state = 'stored'")
                .fetch_one(&self.pool)
                .await?;
        Ok(u64::try_from(bytes).unwrap_or(0))
    }

    /// Bytes of the stored media that the posts or the profile of `user` name.
    pub async fn media_bytes_of(&self, user: &Pubkey) -> anyhow::Result<u64> {
        let bytes: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(m.size), 0) FROM media m
             WHERE m.state = 'stored'
               AND (m.hash IN (SELECT hash FROM post_media WHERE author = ?1)
                 OR m.hash IN (SELECT avatar_hash FROM registrations WHERE pubkey = ?1))",
        )
        .bind(user)
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(bytes).unwrap_or(0))
    }

    /// Record that the file of `hash` holds `size` bytes of type `mime_type`. Returns
    /// false if the blob has no row any more: nothing names it, and the caller deletes
    /// the file.
    pub async fn mark_media_stored(
        &self,
        hash: &BlobHash,
        mime_type: &str,
        size: u64,
    ) -> anyhow::Result<bool> {
        let updated = sqlx::query(
            "UPDATE media SET state = 'stored', mime_type = ?2, size = ?3 WHERE hash = ?1",
        )
        .bind(hash)
        .bind(mime_type)
        .bind(to_i64(size))
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(updated > 0)
    }

    /// Record that `hash` is not fetched: it is too large or of no type the pages show.
    pub async fn mark_media_refused(&self, hash: &BlobHash, size: u64) -> anyhow::Result<()> {
        sqlx::query("UPDATE media SET state = 'refused', size = ?2 WHERE hash = ?1")
            .bind(hash)
            .bind(to_i64(size))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Try `hash` again at `next_attempt_at`. A failed attempt is counted.
    pub async fn postpone_media(
        &self,
        hash: &BlobHash,
        next_attempt_at: i64,
        failed: bool,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "UPDATE media SET next_attempt_at = ?2, attempts = attempts + ?3
             WHERE hash = ?1 AND state = 'pending'",
        )
        .bind(hash)
        .bind(next_attempt_at)
        .bind(i64::from(failed))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The content type of `hash`, if the server holds its file and a stored post or the
    /// profile of an active registration names it. Media of a deleted post or of a removed
    /// user is not served from that moment on.
    pub async fn get_served_media(&self, hash: &BlobHash) -> anyhow::Result<Option<String>> {
        let sql = format!(
            "SELECT m.mime_type FROM media m
             WHERE m.hash = ?1 AND m.state = 'stored' AND m.mime_type IS NOT NULL AND {NAMED}"
        );
        let mime_type = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(hash)
            .fetch_optional(&self.pool)
            .await?;
        Ok(mime_type)
    }

    /// The content types of the blobs among `hashes` whose files the server holds.
    pub async fn get_media_types(
        &self,
        hashes: &[BlobHash],
    ) -> anyhow::Result<HashMap<BlobHash, String>> {
        if hashes.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(BlobHash, String)> = sqlx::query_as(
            "SELECT hash, mime_type FROM media
             WHERE state = 'stored' AND mime_type IS NOT NULL
               AND hash IN (SELECT value FROM json_each(?1))",
        )
        .bind(serde_json::to_string(hashes)?)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// Delete the rows of the blobs that nothing names any more and return their hashes
    /// with whether a file was stored for them, which the caller deletes.
    pub async fn take_unreferenced_media(&self) -> anyhow::Result<Vec<(BlobHash, bool)>> {
        let sql =
            format!("DELETE FROM media AS m WHERE NOT {NAMED} RETURNING hash, state = 'stored'");
        let removed = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?;
        Ok(removed)
    }

    /// The hashes of the blobs whose files the server holds.
    pub async fn stored_media(&self) -> anyhow::Result<Vec<BlobHash>> {
        let hashes = sqlx::query_scalar("SELECT hash FROM media WHERE state = 'stored'")
            .fetch_all(&self.pool)
            .await?;
        Ok(hashes)
    }

    /// The state, the attempts and the size of the row of `hash`.
    #[cfg(test)]
    pub async fn media_state(&self, hash: &BlobHash) -> Option<(String, i64, i64)> {
        sqlx::query_as("SELECT state, attempts, size FROM media WHERE hash = ?1")
            .bind(hash)
            .fetch_optional(&self.pool)
            .await
            .unwrap()
    }

    /// The display names and fetched avatars of the active registrations among `pubkeys`,
    /// in one query.
    pub async fn get_author_cards(
        &self,
        pubkeys: &[Pubkey],
    ) -> anyhow::Result<HashMap<Pubkey, AuthorCard>> {
        if pubkeys.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Pubkey, Option<String>, Option<BlobHash>)> = sqlx::query_as(
            "SELECT r.pubkey, r.display_name,
                    (SELECT m.hash FROM media m
                      WHERE m.hash = r.avatar_hash AND m.state = 'stored'
                        AND m.mime_type LIKE 'image/%')
             FROM registrations r
             WHERE r.is_active = 1 AND r.pubkey IN (SELECT value FROM json_each(?1))",
        )
        .bind(serde_json::to_string(pubkeys)?)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(pubkey, display_name, avatar)| {
                let display_name = display_name.filter(|name| !name.is_empty());
                (
                    pubkey,
                    AuthorCard {
                        display_name,
                        avatar,
                    },
                )
            })
            .collect())
    }

    /// The posts `(author, id)` of `keys` whose authors have an active public
    /// registration, in one query.
    pub async fn get_posts_by_keys(
        &self,
        keys: &[(&Pubkey, &Id)],
    ) -> anyhow::Result<HashMap<(Pubkey, Id), Post>> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        let sql = format!(
            "SELECT p.* FROM posts p {PUBLIC_AUTHOR_JOIN}
             JOIN json_each(?1) k
               ON p.author = json_extract(k.value, '$[0]') AND p.id = json_extract(k.value, '$[1]')"
        );
        let posts = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(serde_json::to_string(keys)?)
            .try_map(post_from_row)
            .fetch_all(&self.pool)
            .await?;
        Ok(posts
            .into_iter()
            .map(|post| ((post.author.clone(), post.id.clone()), post))
            .collect())
    }

    /// The replies to the post `(author, id)` by authors with an active public
    /// registration, oldest first.
    pub async fn get_replies(
        &self,
        author: &Pubkey,
        id: &Id,
        limit: i64,
    ) -> anyhow::Result<Vec<Post>> {
        let sql = format!(
            "SELECT p.* FROM posts p {PUBLIC_AUTHOR_JOIN}
             WHERE p.reply_to_author = ?1 AND p.reply_to = ?2
             ORDER BY p.timestamp, p.id LIMIT ?3"
        );
        let posts = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(id)
            .bind(limit)
            .try_map(post_from_row)
            .fetch_all(&self.pool)
            .await?;
        Ok(posts)
    }
}
