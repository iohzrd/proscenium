use crate::error::AppError;
use crate::types::PostScope;
use protocol::{Id, MediaAttachment, Post, Pubkey, Signature};
use sqlx::Row;

use super::sync::NOT_DELETED;
use super::{Cursor, Storage, page_limit, sql_timestamp};

/// Column list matching the indexes read by `row_to_post`.
pub(super) const POST_COLUMNS: &str = "id, author, content, timestamp, media_json, reply_to, reply_to_author, quote_of, quote_of_author, signature";

/// Predicate that excludes posts of muted and blocked authors.
const AUTHOR_NOT_HIDDEN: &str =
    "author NOT IN (SELECT pubkey FROM moderation WHERE state='active')";

/// Rows `search_posts` reads at a time.
const SEARCH_BATCH: usize = 500;

/// Predicate that selects a repost: a post with `quote_of` set, no text and no media.
/// A post with `quote_of` and text or media is a quote.
pub(super) const IS_PURE_REPOST: &str = "content='' AND media_json='[]'";

/// A `LIKE` pattern, for `ESCAPE '\\'`, that matches the text containing `word`.
fn like_pattern(word: &str) -> String {
    let mut pattern = String::with_capacity(word.len() + 2);
    pattern.push('%');
    for c in word.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

impl Storage {
    fn row_to_post(row: &sqlx::sqlite::SqliteRow) -> Result<Post, AppError> {
        let media_json: String = row.get(4);
        let media: Vec<MediaAttachment> = serde_json::from_str(&media_json)?;
        Ok(Post {
            id: row.get(0),
            author: row.get(1),
            content: row.get(2),
            timestamp: row.get::<i64, _>(3) as u64,
            media,
            reply_to: row.get(5),
            reply_to_author: row.get(6),
            quote_of: row.get(7),
            quote_of_author: row.get(8),
            signature: row.get(9),
        })
    }

    pub(super) fn rows_to_posts(rows: &[sqlx::sqlite::SqliteRow]) -> Result<Vec<Post>, AppError> {
        rows.iter().map(Self::row_to_post).collect()
    }

    /// Insert a post. Returns `false` if a row with the same `(author, id)` already exists
    /// or its author is blocked: a sync that runs while the user blocks the author stores
    /// nothing after the block.
    pub async fn insert_post(&self, post: &Post) -> Result<bool, AppError> {
        let media_json = serde_json::to_string(&post.media)?;
        let result = sqlx::query(
            "INSERT OR IGNORE INTO posts (id, author, content, timestamp, media_json, reply_to, reply_to_author, quote_of, quote_of_author, signature)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10
             WHERE NOT EXISTS (SELECT 1 FROM moderation
                 WHERE pubkey=?2 AND kind='block' AND state='active')",
        )
        .bind(&post.id)
        .bind(&post.author)
        .bind(&post.content)
        .bind(post.timestamp as i64)
        .bind(&media_json)
        .bind(&post.reply_to)
        .bind(&post.reply_to_author)
        .bind(&post.quote_of)
        .bind(&post.quote_of_author)
        .bind(&post.signature)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Return the post with this id.
    ///
    /// `validate_post` requires the id to be a hash of the post content including the author,
    /// so at most one validated post has a given id. If rows of several authors share an id,
    /// the row with the smallest author key is returned.
    pub async fn get_post_by_id(&self, id: &Id) -> Result<Option<Post>, AppError> {
        let sql = format!("SELECT {POST_COLUMNS} FROM posts WHERE id=?1 ORDER BY author LIMIT 1");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(Self::row_to_post).transpose()
    }

    /// Home feed of `viewer`: posts by `viewer` and by the authors `viewer` follows,
    /// without muted and blocked authors, ordered by `(timestamp, id)` descending.
    /// `before` selects the rows after that position in this order.
    pub async fn get_feed(
        &self,
        viewer: &Pubkey,
        limit: usize,
        before: Option<Cursor<'_>>,
    ) -> Result<Vec<Post>, AppError> {
        let mut sql = format!(
            "SELECT {POST_COLUMNS} FROM posts
             WHERE (author = ?1 OR EXISTS (
                        SELECT 1 FROM social_graph s
                        WHERE s.follower = ?1 AND s.followee = posts.author AND s.state = 'active'))
               AND {AUTHOR_NOT_HIDDEN}"
        );
        if before.is_some() {
            sql.push_str(" AND (timestamp, id) < (?3, ?4)");
        }
        sql.push_str(" ORDER BY timestamp DESC, id DESC LIMIT ?2");

        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(viewer)
            .bind(page_limit(limit));
        if let Some((timestamp, id)) = before {
            query = query.bind(sql_timestamp(timestamp)).bind(id);
        }
        let rows = query.fetch_all(&self.pool).await?;
        Self::rows_to_posts(&rows)
    }

    /// Stored posts whose text contains every one of `words`, which are in lower case,
    /// without regard to case, of `scope`: every post, one user's, or the bookmarked
    /// ones, which are all listed when there is no word. Without muted and
    /// blocked authors, ordered by `(timestamp, id)` descending; `before` selects the
    /// rows after that position in this order. Fewer than `limit` posts are returned
    /// only when no more match.
    ///
    /// A word of ASCII characters is matched in SQL with `LIKE`, which ignores the case
    /// of ASCII letters. The posts are then compared in lower case here, `SEARCH_BATCH`
    /// rows at a time, which also ignores the case of other letters.
    pub async fn search_posts(
        &self,
        words: &[String],
        scope: &PostScope,
        limit: usize,
        before: Option<Cursor<'_>>,
    ) -> Result<Vec<Post>, AppError> {
        let limit = limit.min(super::MAX_PAGE_SIZE);
        let bookmarked = *scope == PostScope::Bookmarked;
        if (words.is_empty() && !bookmarked) || limit == 0 {
            return Ok(Vec::new());
        }
        let author = match scope {
            PostScope::Author(author) => Some(author),
            PostScope::All | PostScope::Bookmarked => None,
        };
        let patterns: Vec<String> = words
            .iter()
            .filter(|word| word.is_ascii())
            .map(|word| like_pattern(word))
            .collect();
        // ?1 and ?2: the position to read after; ?3: the batch size; ?4: the author.
        // The query of the first batch, and of the later ones, which read on from the
        // position (left out of the first rather than written `?1 IS NULL OR ...`, which
        // SQLite cannot use the (timestamp, id) index for).
        let mut filters = String::new();
        if !words.is_empty() {
            filters.push_str(" AND content != ''");
        }
        if author.is_some() {
            filters.push_str(" AND author = ?4");
        }
        if bookmarked {
            filters.push_str(" AND id IN (SELECT post_id FROM bookmarks WHERE state = 'active')");
        }
        for ix in 0..patterns.len() {
            filters.push_str(&format!(" AND content LIKE ?{} ESCAPE '\\'", ix + 5));
        }
        let query_from = |position: &str| {
            format!(
                "SELECT {POST_COLUMNS} FROM posts
                 WHERE {AUTHOR_NOT_HIDDEN}{position}{filters}
                 ORDER BY timestamp DESC, id DESC LIMIT ?3"
            )
        };
        let (first, next) = (
            query_from(""),
            query_from(" AND (timestamp, id) < (?1, ?2)"),
        );

        let mut position = before.map(|(timestamp, id)| (timestamp, id.cloned()));
        let mut found = Vec::new();
        loop {
            let sql = if position.is_some() { &next } else { &first };
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(
                    position
                        .as_ref()
                        .map(|(timestamp, _)| sql_timestamp(*timestamp)),
                )
                .bind(position.as_ref().and_then(|(_, id)| id.as_ref()))
                .bind(SEARCH_BATCH as i64)
                .bind(author);
            for pattern in &patterns {
                query = query.bind(pattern);
            }
            let rows = query.fetch_all(&self.pool).await?;
            let posts = Self::rows_to_posts(&rows)?;
            let read = posts.len();
            position = posts.last().map(|p| (p.timestamp, Some(p.id.clone())));
            for post in posts {
                let text = post.content.to_lowercase();
                if words.iter().all(|word| text.contains(word.as_str())) {
                    found.push(post);
                    if found.len() == limit {
                        return Ok(found);
                    }
                }
            }
            if read < SEARCH_BATCH {
                return Ok(found);
            }
        }
    }

    /// Remove the rows that refer to post `id`: interactions that target it and its
    /// notifications are deleted; its bookmark is set to `state='removed'`, because device
    /// sync merges bookmark rows by `last_changed_at` and needs the row to carry the removal.
    pub(super) async fn delete_post_dependents(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        id: &Id,
    ) -> Result<(), AppError> {
        sqlx::query("DELETE FROM interactions WHERE target_post_id=?1")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "UPDATE bookmarks SET state='removed', last_changed_at=MAX(?2, last_changed_at + 1)
             WHERE post_id=?1 AND state='active'",
        )
        .bind(id)
        .bind(protocol::now_millis() as i64)
        .execute(&mut **tx)
        .await?;
        sqlx::query("DELETE FROM notifications WHERE post_id=?1 OR target_post_id=?1")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// Delete the post `(author, id)` together with the interactions that target it, its
    /// bookmark and its notifications, and store the signed deletion `signature`, in one
    /// transaction.
    ///
    /// Returns `false` and changes nothing if `author` has no post with this id, so a
    /// delete issued by one author cannot remove rows that refer to another author's post.
    pub async fn delete_post(
        &self,
        author: &Pubkey,
        id: &Id,
        signature: &Signature,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let media = Self::post_media(&mut tx, author, id).await?;
        let result = sqlx::query("DELETE FROM posts WHERE author=?1 AND id=?2")
            .bind(author)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if result.rows_affected() == 0 {
            return Ok(false);
        }
        Self::delete_post_dependents(&mut tx, id).await?;
        Self::insert_post_tombstone(&mut tx, author, id, signature).await?;
        Self::mark_unreferenced_media_for_removal(&mut tx, &media).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// The blobs the stored post `(author, id)` names, from the media index the database
    /// keeps (`media_refs`).
    pub(super) async fn post_media(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        author: &Pubkey,
        id: &Id,
    ) -> Result<Vec<String>, AppError> {
        let media = sqlx::query_scalar(
            "SELECT hash FROM media_refs WHERE source = 'post' AND owner = ?1 || '/' || ?2",
        )
        .bind(author)
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
        Ok(media)
    }

    /// Delete what is stored of the content of `author`, as on an unfollow: every post of
    /// `author`, their deletions and the notifications that refer to those posts, and
    /// every interaction of `author` and their deletions; mark for removal the media of
    /// those posts that nothing else stored names (`mark_unreferenced_media_for_removal`),
    /// which the media cleanup then removes, and delete the profile of `author` if nothing
    /// refers to them any more (`delete_unreferenced_identities_tx`), in one transaction.
    /// Returns the number of posts deleted. The caller never passes the local user.
    ///
    /// Bookmark rows and the interactions of others with those posts are kept: this
    /// removes the local copies of content that still exists on its author's devices,
    /// which a later sync brings again.
    pub async fn delete_author_content(&self, author: &Pubkey) -> Result<u64, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let deleted = Self::delete_author_content_in(&mut tx, author).await?;
        tx.commit().await?;
        Ok(deleted)
    }

    /// `delete_author_content` within `tx`.
    pub(super) async fn delete_author_content_in(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        author: &Pubkey,
    ) -> Result<u64, AppError> {
        let deleted = Self::delete_posts_by_author_in(tx, author).await?;
        Self::delete_interactions_by_author_in(tx, author).await?;
        super::peer_identities::delete_unreferenced_identities_tx(tx, std::slice::from_ref(author))
            .await?;
        Ok(deleted)
    }

    /// Delete every stored post of `author`, their deletions and the notifications that
    /// refer to those posts, and mark for removal the media of those posts that nothing
    /// else stored names, within `tx`.
    pub(super) async fn delete_posts_by_author_in(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        author: &Pubkey,
    ) -> Result<u64, AppError> {
        let media: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT json_extract(media.value, '$.hash')
             FROM posts, json_each(posts.media_json) AS media WHERE posts.author=?1
             UNION
             SELECT json_extract(media.value, '$.poster.hash')
             FROM posts, json_each(posts.media_json) AS media WHERE posts.author=?1",
        )
        .bind(author)
        .fetch_all(&mut **tx)
        .await?;
        sqlx::query(
            "DELETE FROM notifications WHERE post_id IN (SELECT id FROM posts WHERE author=?1) OR target_post_id IN (SELECT id FROM posts WHERE author=?1)",
        )
        .bind(author)
        .execute(&mut **tx)
        .await?;
        let result = sqlx::query("DELETE FROM posts WHERE author=?1")
            .bind(author)
            .execute(&mut **tx)
            .await?;
        // With the posts gone, their deletions keep nothing out; a later sync brings them
        // again with the posts.
        sqlx::query("DELETE FROM post_tombstones WHERE author=?1")
            .bind(author)
            .execute(&mut **tx)
            .await?;
        let media: Vec<String> = media.into_iter().flatten().collect();
        Self::mark_unreferenced_media_for_removal(tx, &media).await?;
        Ok(result.rows_affected())
    }

    /// Store `repost`, a repost (no text, no media) of the post it quotes, unless its
    /// author already has one of that post. The check and the insert are one write
    /// transaction, so two calls at the same time store one repost. Returns whether it
    /// was stored.
    pub async fn insert_repost(&self, repost: &Post) -> Result<bool, AppError> {
        let Some(target) = &repost.quote_of else {
            return Err(AppError::Other("a repost quotes a post".into()));
        };
        if !repost.content.is_empty() || !repost.media.is_empty() {
            return Err(AppError::Other("a repost has no text and no media".into()));
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM posts WHERE author=?1 AND quote_of=?2 AND {IS_PURE_REPOST})"
        );
        let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(&repost.author)
            .bind(target)
            .fetch_one(&mut *tx)
            .await?;
        if exists {
            return Ok(false);
        }
        let inserted = sqlx::query(
            "INSERT OR IGNORE INTO posts (id, author, content, timestamp, media_json, reply_to, reply_to_author, quote_of, quote_of_author, signature)
             VALUES (?1, ?2, '', ?3, '[]', ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(&repost.id)
        .bind(&repost.author)
        .bind(repost.timestamp as i64)
        .bind(&repost.reply_to)
        .bind(&repost.reply_to_author)
        .bind(target)
        .bind(&repost.quote_of_author)
        .bind(&repost.signature)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        tx.commit().await?;
        Ok(inserted)
    }

    /// True if `author` has a repost (no text, no media) of `target_post_id`.
    pub async fn has_repost(&self, author: &Pubkey, target_post_id: &Id) -> Result<bool, AppError> {
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM posts WHERE author=?1 AND quote_of=?2 AND {IS_PURE_REPOST})"
        );
        let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(target_post_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(exists)
    }

    /// Delete every repost (no text, no media) of `target_post_id` by `author`, with the
    /// rows that refer to each deleted post, and store the deletion of each signed by
    /// `sign`, in one transaction. Quotes are kept. Returns the ids of the deleted posts.
    pub async fn delete_repost_by_target(
        &self,
        author: &Pubkey,
        target_post_id: &Id,
        sign: impl Fn(&Id) -> Signature,
    ) -> Result<Vec<Id>, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let sql = format!(
            "DELETE FROM posts WHERE author=?1 AND quote_of=?2 AND {IS_PURE_REPOST} RETURNING id"
        );
        let ids: Vec<Id> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(target_post_id)
            .fetch_all(&mut *tx)
            .await?;
        for id in &ids {
            Self::delete_post_dependents(&mut tx, id).await?;
            Self::insert_post_tombstone(&mut tx, author, id, &sign(id)).await?;
        }
        tx.commit().await?;
        Ok(ids)
    }

    /// Posts of `author` ordered by `(timestamp, id)` descending.
    /// `before` selects the rows after that position in this order.
    pub async fn get_posts_by_author(
        &self,
        author: &Pubkey,
        limit: usize,
        before: Option<Cursor<'_>>,
        media_filter: Option<&str>,
    ) -> Result<Vec<Post>, AppError> {
        let filter_clause = match media_filter {
            Some("images") => " AND media_json LIKE '%image/%'",
            Some("videos") => " AND media_json LIKE '%video/%'",
            Some("audio") => " AND media_json LIKE '%audio/%'",
            Some("files") => {
                " AND media_json != '[]' AND media_json NOT LIKE '%image/%' AND media_json NOT LIKE '%video/%' AND media_json NOT LIKE '%audio/%'"
            }
            Some("text") => " AND media_json = '[]'",
            _ => "",
        };

        let mut sql = format!("SELECT {POST_COLUMNS} FROM posts WHERE author=?1{filter_clause}");
        if before.is_some() {
            sql.push_str(" AND (timestamp, id) < (?3, ?4)");
        }
        sql.push_str(" ORDER BY timestamp DESC, id DESC LIMIT ?2");

        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(page_limit(limit));
        if let Some((timestamp, id)) = before {
            query = query.bind(sql_timestamp(timestamp)).bind(id);
        }
        let rows = query.fetch_all(&self.pool).await?;
        Self::rows_to_posts(&rows)
    }

    /// The ids of the posts by `author`, oldest first, without the posts kept after
    /// their deletion (`NOT_DELETED`), as the three counts below.
    pub async fn get_post_ids_by_author(&self, author: &Pubkey) -> Result<Vec<Id>, AppError> {
        let sql = format!(
            "SELECT id FROM posts WHERE author=?1 AND {NOT_DELETED} ORDER BY timestamp ASC, id ASC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    pub async fn count_posts_by_author(&self, author: &Pubkey) -> Result<u64, AppError> {
        let sql = format!("SELECT COUNT(*) FROM posts WHERE author=?1 AND {NOT_DELETED}");
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .fetch_one(&self.pool)
            .await?;
        Ok(count as u64)
    }

    pub async fn newest_post_timestamp(&self, author: &Pubkey) -> Result<u64, AppError> {
        let sql = format!("SELECT MAX(timestamp) FROM posts WHERE author=?1 AND {NOT_DELETED}");
        let ts: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .fetch_one(&self.pool)
            .await?;
        Ok(ts.unwrap_or(0) as u64)
    }

    pub async fn count_posts_after(&self, author: &Pubkey, after_ts: u64) -> Result<u64, AppError> {
        let sql = format!(
            "SELECT COUNT(*) FROM posts WHERE author=?1 AND timestamp > ?2 AND {NOT_DELETED}"
        );
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(sql_timestamp(after_ts))
            .fetch_one(&self.pool)
            .await?;
        Ok(count as u64)
    }

    /// True if the post `id` is stored under a tombstone: its author deleted it and the
    /// user chose to keep such posts.
    pub async fn is_post_kept(&self, id: &Id) -> Result<bool, AppError> {
        let sql = format!("SELECT COUNT(*) > 0 FROM posts WHERE id=?1 AND NOT ({NOT_DELETED})");
        let kept: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        Ok(kept)
    }

    /// Delete the posts stored under a tombstone, or only the one with the id `only`,
    /// together with the interactions that target them, their bookmarks and their
    /// notifications, in one transaction, and mark for removal the media that nothing
    /// stored names any more (`mark_unreferenced_media_for_removal`). Returns the number
    /// of posts deleted.
    pub async fn delete_kept_posts(&self, only: Option<&Id>) -> Result<u64, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let sql = format!(
            "SELECT author, id FROM posts WHERE (?1 IS NULL OR id=?1) AND NOT ({NOT_DELETED})"
        );
        let kept: Vec<(Pubkey, Id)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(only)
            .fetch_all(&mut *tx)
            .await?;
        let mut media = Vec::new();
        for (author, id) in &kept {
            media.extend(Self::post_media(&mut tx, author, id).await?);
            sqlx::query("DELETE FROM posts WHERE author=?1 AND id=?2")
                .bind(author)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            Self::delete_post_dependents(&mut tx, id).await?;
        }
        Self::mark_unreferenced_media_for_removal(&mut tx, &media).await?;
        tx.commit().await?;
        Ok(kept.len() as u64)
    }

    /// Replies to `parent_post_id` without muted and blocked authors, ordered by
    /// `(timestamp, id)` ascending. `after` selects the rows after that position.
    pub async fn get_replies(
        &self,
        parent_post_id: &Id,
        limit: usize,
        after: Option<Cursor<'_>>,
    ) -> Result<Vec<Post>, AppError> {
        let mut sql =
            format!("SELECT {POST_COLUMNS} FROM posts WHERE reply_to=?1 AND {AUTHOR_NOT_HIDDEN}");
        if after.is_some() {
            sql.push_str(" AND (timestamp, id) > (?3, ?4)");
        }
        sql.push_str(" ORDER BY timestamp ASC, id ASC LIMIT ?2");

        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(parent_post_id)
            .bind(page_limit(limit));
        if let Some((timestamp, id)) = after {
            query = query.bind(sql_timestamp(timestamp)).bind(id);
        }
        let rows = query.fetch_all(&self.pool).await?;
        Self::rows_to_posts(&rows)
    }
}
