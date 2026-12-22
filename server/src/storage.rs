use futures_lite::Stream;
use protocol::{
    Id, Interaction, InteractionKind, LinkedDevicesAnnouncement, Post, Profile,
    ProfileUpdateRequest, Pubkey, RegistrationRequest, ServerUser, Signature, TrendingHashtag,
    Visibility, announcement_replaces, now_millis,
};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
    SqliteRow,
};
use sqlx::{Row, Sqlite, Transaction};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

mod media;
mod moderation;
#[cfg(test)]
mod tests;

pub use media::{AuthorCard, MediaJob};
pub use moderation::{ReportOutcome, StoredReport};

pub struct Storage {
    pool: SqlitePool,
    limits: ContentLimits,
}

/// Per-user limits of the stored interactions and deletions, from `[limits]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentLimits {
    pub max_interactions_per_user: u32,
    /// Applies to the post deletions and to the interaction deletions of a user, each.
    pub max_tombstones_per_user: u32,
}

impl From<&crate::config::LimitsConfig> for ContentLimits {
    fn from(limits: &crate::config::LimitsConfig) -> Self {
        Self {
            max_interactions_per_user: limits.max_interactions_per_user,
            max_tombstones_per_user: limits.max_tombstones_per_user,
        }
    }
}

impl Default for ContentLimits {
    fn default() -> Self {
        Self::from(&crate::config::LimitsConfig::default())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostStats {
    /// Number of distinct authors with a `Like` interaction on the post.
    pub likes: i64,
    /// Posts that quote the post with empty content and no media.
    pub reposts: i64,
    pub replies: i64,
    /// Posts that quote the post with content or media.
    pub quotes: i64,
}

impl PostStats {
    pub fn is_empty(&self) -> bool {
        self.likes == 0 && self.reposts == 0 && self.replies == 0 && self.quotes == 0
    }
}

/// One change to a registration. The caller has verified every signature in it.
#[derive(Debug, Clone, Copy)]
pub enum RegistrationChange<'a> {
    /// `POST /api/v1/register`.
    Register(&'a RegistrationRequest),
    /// `DELETE /api/v1/register`.
    Unregister(&'a RegistrationRequest),
    /// `PUT /api/v1/register`.
    UpdateProfile(&'a ProfileUpdateRequest),
    /// A signed profile received over gossip or sync.
    PeerProfile {
        master_pubkey: &'a Pubkey,
        profile: &'a Profile,
    },
}

impl<'a> RegistrationChange<'a> {
    pub fn master_pubkey(&self) -> &'a Pubkey {
        match *self {
            Self::Register(req) | Self::Unregister(req) => &req.master_pubkey,
            Self::UpdateProfile(req) => &req.master_pubkey,
            Self::PeerProfile { master_pubkey, .. } => master_pubkey,
        }
    }

    /// `timestamp` of the signed HTTP request, if the change is one.
    fn request_timestamp(&self) -> Option<u64> {
        match *self {
            Self::Register(req) | Self::Unregister(req) => Some(req.timestamp),
            Self::UpdateProfile(req) => Some(req.timestamp),
            Self::PeerProfile { .. } => None,
        }
    }
}

/// Limits applied when a change creates or reactivates a registration.
#[derive(Debug, Clone, Copy)]
pub struct RegistrationPolicy {
    pub registration_open: bool,
    pub max_registered_users: u32,
}

/// State of a registration after `Storage::apply_registration_change`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeOutcome {
    /// Whether the registration was active before the change.
    pub was_active: bool,
    pub is_active: bool,
    /// `Public` or `Listed`. Posts are stored only for `Public`.
    pub visibility: Visibility,
    pub registered_at: i64,
    /// False if the change carried a profile that `apply_profile` did not store: its
    /// `(updated_at, signature)` is not greater than the stored pair.
    pub profile_stored: bool,
}

/// Why a change was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// `timestamp` is not greater than that of the last accepted request.
    Replayed,
    /// No active registration exists for the master pubkey.
    NotRegistered,
    /// The registration was deactivated for inactivity (`expire_inactive_registrations`).
    Expired,
    RegistrationClosed,
    UserLimitReached,
    /// Private visibility was requested.
    PrivateVisibility,
    /// The operator removed the user (`Storage::ban_user`).
    Removed,
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Replayed => "timestamp is not newer than the last accepted request",
            Self::NotRegistered => "user not registered",
            Self::Expired => "registration expired after inactivity; register again",
            Self::RegistrationClosed => "registration is closed",
            Self::UserLimitReached => "registration limit reached",
            Self::PrivateVisibility => "private users cannot register with servers",
            Self::Removed => "this server removed the user and does not accept the registration",
        })
    }
}

#[derive(Debug)]
pub enum ChangeError {
    Rejected(Rejection),
    Storage(anyhow::Error),
}

impl std::fmt::Display for ChangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(rejection) => rejection.fmt(f),
            Self::Storage(e) => write!(f, "storage error: {e}"),
        }
    }
}

impl std::error::Error for ChangeError {}

impl From<Rejection> for ChangeError {
    fn from(rejection: Rejection) -> Self {
        Self::Rejected(rejection)
    }
}

impl From<sqlx::Error> for ChangeError {
    fn from(e: sqlx::Error) -> Self {
        Self::Storage(e.into())
    }
}

impl From<serde_json::Error> for ChangeError {
    fn from(e: serde_json::Error) -> Self {
        Self::Storage(e.into())
    }
}

/// Result of offering a device announcement to `Storage::cache_announcement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnouncementOutcome {
    /// The device NodeId list was replaced.
    Stored,
    /// The stored announcement has an equal or higher version; the list was kept.
    NotNewer,
}

/// What the server stores for one author, as sent in a `SyncRequest`.
#[derive(Debug, Clone, Default)]
pub struct SyncCursor {
    /// Earliest timestamp of the posts and interactions requested, `SyncRequest::since`.
    pub since: u64,
    /// Ids of the stored posts with a timestamp at or after `since`, newest first.
    pub post_ids: Vec<Id>,
    pub newest_post_timestamp: u64,
    pub interaction_count: u64,
    pub newest_interaction_timestamp: u64,
    pub tombstone_count: u64,
}

/// Result of `Storage::insert_posts` and `Storage::insert_interactions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InsertCount {
    /// Rows inserted.
    pub stored: usize,
    /// Items not inserted because the per-user limit was reached.
    pub over_limit: usize,
}

#[derive(sqlx::FromRow)]
struct RegistrationRow {
    registered_at: i64,
    is_active: bool,
    requested_visibility: String,
    profile_visibility: Option<String>,
    visibility: String,
    last_request_timestamp: i64,
    profile_updated_at: i64,
    profile_signature: Option<Signature>,
    announcement_version: i64,
    announcement_signature: Option<Signature>,
    expired: bool,
}

/// Join that restricts `posts p` to authors with an active public registration.
/// Where a page of posts, newest first, starts: after the post with `timestamp` and `id`,
/// which is the last post of the page before. Without `id`, after every post with
/// `timestamp`, as a client that sends only `before` asks; a post that shares the
/// timestamp of the last one of the page before but was not on it is then skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageStart {
    pub timestamp: i64,
    pub id: Option<Id>,
}

impl PageStart {
    /// The page start of the parameters `before` and `before_id` of a request. `before_id`
    /// alone is ignored.
    pub fn from_params(before: Option<i64>, before_id: Option<Id>) -> Option<Self> {
        before.map(|timestamp| Self {
            timestamp,
            id: before_id,
        })
    }

    /// The bound `(timestamp, id)` that the posts of the page are below. An empty id is
    /// below every id, so that without one no post with `timestamp` is on the page.
    fn bounds(start: Option<&Self>) -> (i64, String) {
        match start {
            Some(start) => (
                start.timestamp,
                start.id.as_ref().map(Id::to_string).unwrap_or_default(),
            ),
            None => (i64::MAX, String::new()),
        }
    }
}

const PUBLIC_AUTHOR_JOIN: &str =
    "JOIN registrations r ON r.pubkey = p.author AND r.is_active = 1 AND r.visibility = 'public'";

/// Per post `(author, id)` of the JSON array `?1` (`[[author, id], ...]`): number of
/// distinct authors with a `Like`, reposts, replies and quotes. Each count is an index
/// search on `idx_interactions_target`, `idx_posts_quote_of` or `idx_posts_reply_to`.
const POST_STATS_SQL: &str = "SELECT t.author, t.id,
    (SELECT COUNT(DISTINCT i.author) FROM interactions i
      WHERE i.target_author = t.author AND i.target_post_id = t.id AND i.kind = 'Like'),
    (SELECT COUNT(*) FROM posts q
      WHERE q.quote_of_author = t.author AND q.quote_of = t.id
        AND q.content = '' AND q.media_json IS NULL),
    (SELECT COUNT(*) FROM posts c
      WHERE c.reply_to_author = t.author AND c.reply_to = t.id),
    (SELECT COUNT(*) FROM posts q
      WHERE q.quote_of_author = t.author AND q.quote_of = t.id
        AND (q.content != '' OR q.media_json IS NOT NULL))
 FROM (SELECT json_extract(value, '$[0]') AS author, json_extract(value, '$[1]') AS id
       FROM json_each(?1)) t";

fn effective_visibility(requested: Visibility, profile: Option<Visibility>) -> Visibility {
    if requested == Visibility::Public && profile != Some(Visibility::Listed) {
        Visibility::Public
    } else {
        Visibility::Listed
    }
}

/// A column error for a stored value that does not convert to the field it fills.
fn column_decode(column: &str, e: impl std::error::Error + Send + Sync + 'static) -> sqlx::Error {
    sqlx::Error::ColumnDecode {
        index: column.to_string(),
        source: Box::new(e),
    }
}

/// The signed post a `posts` row holds. `media_json` is NULL for a post without media.
fn post_from_row(row: SqliteRow) -> Result<Post, sqlx::Error> {
    let timestamp: i64 = row.try_get("timestamp")?;
    let media = match row.try_get::<Option<String>, _>("media_json")? {
        Some(json) => serde_json::from_str(&json).map_err(|e| column_decode("media_json", e))?,
        None => Vec::new(),
    };
    Ok(Post {
        id: row.try_get("id")?,
        author: row.try_get("author")?,
        content: row.try_get("content")?,
        timestamp: u64::try_from(timestamp).map_err(|e| column_decode("timestamp", e))?,
        media,
        reply_to: row.try_get("reply_to")?,
        reply_to_author: row.try_get("reply_to_author")?,
        quote_of: row.try_get("quote_of")?,
        quote_of_author: row.try_get("quote_of_author")?,
        signature: row.try_get("signature")?,
    })
}

/// The signed interaction an `interactions` row holds.
fn interaction_from_row(row: SqliteRow) -> Result<Interaction, sqlx::Error> {
    let kind: String = row.try_get("kind")?;
    let kind = match kind.as_str() {
        "Like" => InteractionKind::Like,
        other => {
            return Err(column_decode(
                "kind",
                std::io::Error::other(format!("unknown interaction kind {other}")),
            ));
        }
    };
    let timestamp: i64 = row.try_get("timestamp")?;
    Ok(Interaction {
        id: row.try_get("id")?,
        author: row.try_get("author")?,
        kind,
        target_post_id: row.try_get("target_post_id")?,
        target_author: row.try_get("target_author")?,
        timestamp: u64::try_from(timestamp).map_err(|e| column_decode("timestamp", e))?,
        signature: row.try_get("signature")?,
    })
}

/// A user of `Storage::USER_INFO_SELECT`.
fn user_from_row(row: SqliteRow) -> Result<ServerUser, sqlx::Error> {
    Ok(ServerUser {
        pubkey: row.try_get("pubkey")?,
        display_name: row.try_get("display_name")?,
        bio: row.try_get("bio")?,
        avatar_hash: row.try_get("avatar_hash")?,
        visibility: row.try_get("visibility")?,
        registered_at: row.try_get("registered_at")?,
        post_count: row.try_get("post_count")?,
        latest_post_at: row.try_get("latest_post_at")?,
        transport_node_id: row.try_get("transport_node_id")?,
    })
}

/// A `trending_hashtags` row.
fn trending_from_row(row: SqliteRow) -> Result<TrendingHashtag, sqlx::Error> {
    Ok(TrendingHashtag {
        tag: row.try_get("tag")?,
        post_count: row.try_get("post_count")?,
        unique_authors: row.try_get("unique_authors")?,
        latest_post_at: row.try_get("latest_post_at")?,
        score: row.try_get("score")?,
        computed_at: row.try_get("computed_at")?,
    })
}

fn interaction_kind_str(kind: InteractionKind) -> &'static str {
    match kind {
        InteractionKind::Like => "Like",
    }
}

fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// Escape `%`, `_` and `\` for a `LIKE ... ESCAPE '\'` pattern.
fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Matches counted by `search_posts`.
const MAX_SEARCH_COUNT: i64 = 10_000;
/// Rows deleted per transaction by `prune_older_than` and `purge_pending_content`.
const PRUNE_BATCH: i64 = 1_000;

/// The statements of one purge (`Storage::purge`), each run in batches: the posts,
/// interactions and deletions of the author `?3` stored up to the time `?1`, at most `?2`
/// rows per statement.
const PURGE_SQL: [&str; 4] = [
    "DELETE FROM interactions WHERE rowid IN
         (SELECT rowid FROM interactions WHERE author = ?3 AND indexed_at <= ?1 LIMIT ?2)",
    "DELETE FROM posts WHERE seq IN
         (SELECT seq FROM posts WHERE author = ?3 AND indexed_at <= ?1 LIMIT ?2)",
    "DELETE FROM post_tombstones WHERE (author, id) IN
         (SELECT author, id FROM post_tombstones
          WHERE author = ?3 AND deleted_at <= ?1 LIMIT ?2)",
    "DELETE FROM interaction_tombstones WHERE (author, id) IN
         (SELECT author, id FROM interaction_tombstones
          WHERE author = ?3 AND deleted_at <= ?1 LIMIT ?2)",
];

/// Deletes the deletions of the author `?1` past the newest `?2`.
const TRIM_POST_TOMBSTONES_SQL: &str = "DELETE FROM post_tombstones WHERE (author, id) IN
     (SELECT author, id FROM post_tombstones WHERE author = ?1
      ORDER BY deleted_at DESC, id DESC LIMIT -1 OFFSET ?2)";
const TRIM_INTERACTION_TOMBSTONES_SQL: &str =
    "DELETE FROM interaction_tombstones WHERE (author, id) IN
     (SELECT author, id FROM interaction_tombstones WHERE author = ?1
      ORDER BY deleted_at DESC, id DESC LIMIT -1 OFFSET ?2)";

impl Storage {
    const MIGRATIONS: &'static [(&'static str, &'static str)] = &[
        ("001_schema", include_str!("../migrations/001_schema.sql")),
        (
            "002_moderation",
            include_str!("../migrations/002_moderation.sql"),
        ),
        ("003_media", include_str!("../migrations/003_media.sql")),
        (
            "004_content_limits",
            include_str!("../migrations/004_content_limits.sql"),
        ),
        (
            "005_open_reports",
            include_str!("../migrations/005_open_reports.sql"),
        ),
        (
            "006_removed_posts",
            include_str!("../migrations/006_removed_posts.sql"),
        ),
    ];

    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await?;
        Self::run_migrations(&pool).await?;
        Ok(Self {
            pool,
            limits: ContentLimits::default(),
        })
    }

    /// Replace the per-user limits of interactions and deletions, which are the defaults
    /// of `[limits]` after `open`.
    pub fn with_content_limits(mut self, limits: ContentLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Create an in-memory storage instance for testing.
    #[cfg(test)]
    pub async fn open_in_memory() -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        Self::run_migrations(&pool).await?;
        Ok(Self {
            pool,
            limits: ContentLimits::default(),
        })
    }

    async fn run_migrations(pool: &SqlitePool) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                name TEXT PRIMARY KEY,
                applied_at INTEGER NOT NULL
            )",
        )
        .execute(pool)
        .await?;

        // A database written before the migrations were regrouped holds other names, and
        // its tables exist already.
        let applied: Vec<String> = sqlx::query_scalar("SELECT name FROM schema_migrations")
            .fetch_all(pool)
            .await?;
        if let Some(unknown) = applied
            .iter()
            .find(|name| !Self::MIGRATIONS.iter().any(|(known, _)| known == name))
        {
            anyhow::bail!(
                "the database was written by another version of the server (migration \
                 {unknown}); delete the server.db files of the data directory and start again"
            );
        }

        for (name, sql) in Self::MIGRATIONS {
            let already_applied: bool =
                sqlx::query_scalar("SELECT COUNT(*) > 0 FROM schema_migrations WHERE name = ?1")
                    .bind(name)
                    .fetch_one(pool)
                    .await?;
            if already_applied {
                continue;
            }
            tracing::info!("[storage] applying migration: {name}");
            // One transaction per migration: the statements and the bookkeeping row
            // are applied together or not at all.
            let mut tx = pool.begin().await?;
            sqlx::raw_sql(sqlx::AssertSqlSafe(*sql))
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO schema_migrations (name, applied_at) VALUES (?1, strftime('%s', 'now'))",
            )
            .bind(name)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        Ok(())
    }

    /// Begin a transaction that holds the write lock from its first statement, so rows
    /// read inside it cannot be changed by another writer before it commits.
    async fn begin_write(&self) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
        self.pool.begin_with("BEGIN IMMEDIATE").await
    }

    // --- Registrations ---

    async fn load_registration_row(
        conn: &mut SqliteConnection,
        pubkey: &Pubkey,
    ) -> Result<Option<RegistrationRow>, sqlx::Error> {
        sqlx::query_as::<_, RegistrationRow>(
            "SELECT registered_at, is_active, requested_visibility, profile_visibility, visibility,
                    last_request_timestamp, profile_updated_at, profile_signature,
                    announcement_version, announcement_signature, expired
             FROM registrations WHERE pubkey = ?1",
        )
        .bind(pubkey)
        .fetch_optional(conn)
        .await
    }

    async fn load_active_row(
        conn: &mut SqliteConnection,
        pubkey: &Pubkey,
    ) -> Result<RegistrationRow, ChangeError> {
        Self::load_registration_row(conn, pubkey)
            .await?
            .filter(|row| row.is_active)
            .ok_or(ChangeError::Rejected(Rejection::NotRegistered))
    }

    /// Delete the posts, interactions and tombstones stored for `pubkey`, in the
    /// transaction of `conn`. `request_purge` deletes them in batches instead.
    async fn delete_content(
        conn: &mut SqliteConnection,
        pubkey: &Pubkey,
    ) -> Result<(), sqlx::Error> {
        for sql in [
            "DELETE FROM interactions WHERE author = ?1",
            "DELETE FROM posts WHERE author = ?1",
            "DELETE FROM post_tombstones WHERE author = ?1",
            "DELETE FROM interaction_tombstones WHERE author = ?1",
        ] {
            sqlx::query(sql).bind(pubkey).execute(&mut *conn).await?;
        }
        Ok(())
    }

    /// Mark the registration inactive at time `now` and clear profile and device
    /// columns. The replay and downgrade floors are kept.
    async fn deactivate(
        conn: &mut SqliteConnection,
        pubkey: &Pubkey,
        now: i64,
    ) -> Result<(), sqlx::Error> {
        // The device list is cleared with its version, so the list a device sends after
        // a new registration is stored even if its version is not higher.
        sqlx::query(
            "UPDATE registrations
             SET is_active = 0, last_seen = ?2, profile_visibility = NULL, display_name = NULL,
                 bio = NULL, avatar_hash = NULL, profile_signature = NULL,
                 transport_node_id = NULL, device_node_ids_json = NULL,
                 announcement_version = 0, announcement_signature = NULL, expired = 0
             WHERE pubkey = ?1",
        )
        .bind(pubkey)
        .bind(now)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Record, in the transaction of `conn`, that the content `pubkey` stored up to `now`
    /// is to be deleted by `purge_pending_content`. A pending purge of `pubkey` is moved
    /// to the later time.
    async fn request_purge(
        conn: &mut SqliteConnection,
        pubkey: &Pubkey,
        now: i64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO content_purges (pubkey, requested_at) VALUES (?1, ?2)
             ON CONFLICT(pubkey) DO UPDATE
             SET requested_at = MAX(requested_at, excluded.requested_at)",
        )
        .bind(pubkey)
        .bind(now)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Delete the content of every pending purge (`request_purge`) in batches of
    /// `PRUNE_BATCH` rows, one write transaction each, and then the purge. Content the
    /// user stored after the purge was requested, as after a new registration, is kept.
    /// Returns the number of deleted rows.
    pub async fn purge_pending_content(&self) -> anyhow::Result<u64> {
        let pending: Vec<(Pubkey, i64)> =
            sqlx::query_as("SELECT pubkey, requested_at FROM content_purges")
                .fetch_all(&self.pool)
                .await?;
        let mut deleted = 0;
        for (pubkey, requested_at) in pending {
            deleted += self.purge(&pubkey, requested_at).await?;
        }
        Ok(deleted)
    }

    /// `purge_pending_content` for `pubkey` only.
    async fn purge_content_of(&self, pubkey: &Pubkey) -> anyhow::Result<u64> {
        let requested_at: Option<i64> =
            sqlx::query_scalar("SELECT requested_at FROM content_purges WHERE pubkey = ?1")
                .bind(pubkey)
                .fetch_optional(&self.pool)
                .await?;
        match requested_at {
            Some(requested_at) => self.purge(pubkey, requested_at).await,
            None => Ok(0),
        }
    }

    /// Delete the content of `pubkey` stored up to `requested_at` in batches, then the
    /// pending purge unless it was moved to a later time meanwhile.
    async fn purge(&self, pubkey: &Pubkey, requested_at: i64) -> anyhow::Result<u64> {
        let mut deleted = 0;
        for sql in PURGE_SQL {
            deleted += self
                .delete_in_batches(sql, requested_at, Some(pubkey))
                .await?;
        }
        sqlx::query("DELETE FROM content_purges WHERE pubkey = ?1 AND requested_at = ?2")
            .bind(pubkey)
            .bind(requested_at)
            .execute(&self.pool)
            .await?;
        Ok(deleted)
    }

    /// Run `purge_content_of` after a change that committed, and log a failure: the purge
    /// stays pending and the next `purge_pending_content` completes it.
    async fn purge_after_commit(&self, pubkey: &Pubkey) {
        if let Err(e) = self.purge_content_of(pubkey).await {
            tracing::error!(
                "[storage] deleting the content of {} failed, retried later: {e}",
                pubkey.fmt_short()
            );
        }
    }

    /// Delete inactive registration rows that were deactivated before `before_ms`, except
    /// those whose content is still to be deleted (`request_purge`). Their replay and
    /// downgrade floors are deleted with them. Returns the number of deleted rows.
    pub async fn prune_inactive_registrations(&self, before_ms: i64) -> anyhow::Result<u64> {
        let result = sqlx::query(
            "DELETE FROM registrations WHERE is_active = 0 AND last_seen < ?1
             AND pubkey NOT IN (SELECT pubkey FROM content_purges)",
        )
        .bind(before_ms)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Deactivate every active registration whose `last_active_at` (last accepted signed
    /// request or completed sync) is before `before_ms`, as an unregistration does, and mark
    /// it expired, in one transaction that requests the purge of the public ones' content.
    /// Then run `purge_pending_content`. Returns the master pubkeys of the deactivated
    /// registrations.
    pub async fn expire_inactive_registrations(
        &self,
        before_ms: i64,
        now: i64,
    ) -> anyhow::Result<Vec<Pubkey>> {
        let mut tx = self.begin_write().await?;
        let rows: Vec<(Pubkey, String)> = sqlx::query_as(
            "SELECT pubkey, visibility FROM registrations
             WHERE is_active = 1 AND last_active_at < ?1",
        )
        .bind(before_ms)
        .fetch_all(&mut *tx)
        .await?;
        for (pubkey, visibility) in &rows {
            if visibility == "public" {
                Self::request_purge(&mut tx, pubkey, now).await?;
            }
            Self::deactivate(&mut tx, pubkey, now).await?;
            sqlx::query("UPDATE registrations SET expired = 1 WHERE pubkey = ?1")
                .bind(pubkey)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        if let Err(e) = self.purge_pending_content().await {
            tracing::error!("[storage] deleting the content of expired users failed: {e}");
        }
        Ok(rows.into_iter().map(|(pubkey, _)| pubkey).collect())
    }

    /// Apply one registration, unregistration or profile change in one transaction.
    ///
    /// For a signed HTTP request the transaction first rejects a `timestamp` that is not
    /// greater than the last accepted one. A profile is stored only under the rule of
    /// `apply_profile`; a profile with private visibility deactivates
    /// the registration. When the registration stops being active with public visibility,
    /// the transaction requests the purge of the user's posts, interactions and tombstones
    /// (`request_purge`), which runs in batches after the commit.
    pub async fn apply_registration_change(
        &self,
        change: &RegistrationChange<'_>,
        policy: &RegistrationPolicy,
    ) -> Result<ChangeOutcome, ChangeError> {
        let now = to_i64(now_millis());
        let pubkey = change.master_pubkey();
        let mut tx = self.begin_write().await?;
        let row = Self::load_registration_row(&mut tx, pubkey).await?;

        if let (Some(timestamp), Some(row)) = (change.request_timestamp(), &row)
            && to_i64(timestamp) <= row.last_request_timestamp
        {
            return Err(Rejection::Replayed.into());
        }

        let was_active = row.as_ref().is_some_and(|r| r.is_active);
        let was_public = was_active && row.as_ref().is_some_and(|r| r.visibility == "public");

        let outcome = match *change {
            RegistrationChange::Register(req) => {
                if req.visibility == Visibility::Private {
                    return Err(Rejection::PrivateVisibility.into());
                }
                if Self::is_banned(&mut tx, pubkey).await? {
                    return Err(Rejection::Removed.into());
                }
                if !was_active {
                    if !policy.registration_open {
                        return Err(Rejection::RegistrationClosed.into());
                    }
                    let active: i64 = sqlx::query_scalar(
                        "SELECT COUNT(*) FROM registrations WHERE is_active = 1",
                    )
                    .fetch_one(&mut *tx)
                    .await?;
                    if active >= i64::from(policy.max_registered_users) {
                        return Err(Rejection::UserLimitReached.into());
                    }
                }
                let active_row = row.as_ref().filter(|r| r.is_active);
                let profile_visibility = active_row
                    .and_then(|r| r.profile_visibility.as_deref())
                    .and_then(|v| v.parse::<Visibility>().ok());
                let visibility = effective_visibility(req.visibility, profile_visibility);
                let registered_at = active_row.map_or(now, |r| r.registered_at);
                sqlx::query(
                    "INSERT INTO registrations
                        (pubkey, registered_at, last_seen, is_active, requested_visibility,
                         visibility, transport_node_id, last_request_timestamp, last_active_at,
                         expired)
                     VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?3, 0)
                     ON CONFLICT(pubkey) DO UPDATE SET
                        registered_at = excluded.registered_at,
                        last_seen = excluded.last_seen,
                        is_active = 1,
                        requested_visibility = excluded.requested_visibility,
                        visibility = excluded.visibility,
                        transport_node_id = excluded.transport_node_id,
                        last_request_timestamp = excluded.last_request_timestamp,
                        last_active_at = excluded.last_active_at,
                        expired = 0",
                )
                .bind(pubkey)
                .bind(registered_at)
                .bind(now)
                .bind(req.visibility.to_string())
                .bind(visibility.to_string())
                .bind(&req.transport_node_id)
                .bind(to_i64(req.timestamp))
                .execute(&mut *tx)
                .await?;
                ChangeOutcome {
                    was_active,
                    is_active: true,
                    visibility,
                    registered_at,
                    profile_stored: true,
                }
            }
            RegistrationChange::Unregister(req) => {
                let row = row
                    .filter(|r| r.is_active)
                    .ok_or(Rejection::NotRegistered)?;
                Self::deactivate(&mut tx, pubkey, now).await?;
                sqlx::query(
                    "UPDATE registrations SET last_request_timestamp = ?2 WHERE pubkey = ?1",
                )
                .bind(pubkey)
                .bind(to_i64(req.timestamp))
                .execute(&mut *tx)
                .await?;
                ChangeOutcome {
                    was_active,
                    is_active: false,
                    visibility: Visibility::Listed,
                    registered_at: row.registered_at,
                    profile_stored: true,
                }
            }
            RegistrationChange::UpdateProfile(req) => {
                let row = match row {
                    Some(row) if row.is_active => row,
                    Some(row) if row.expired => return Err(Rejection::Expired.into()),
                    _ => return Err(Rejection::NotRegistered.into()),
                };
                sqlx::query(
                    "UPDATE registrations SET last_request_timestamp = ?2, last_active_at = ?3
                     WHERE pubkey = ?1",
                )
                .bind(pubkey)
                .bind(to_i64(req.timestamp))
                .bind(now)
                .execute(&mut *tx)
                .await?;
                Self::apply_profile(&mut tx, pubkey, &row, &req.profile, now).await?
            }
            RegistrationChange::PeerProfile { profile, .. } => {
                let row = row
                    .filter(|r| r.is_active)
                    .ok_or(Rejection::NotRegistered)?;
                Self::apply_profile(&mut tx, pubkey, &row, profile, now).await?
            }
        };

        let is_public = outcome.is_active && outcome.visibility == Visibility::Public;
        let purge = was_public && !is_public;
        if purge {
            Self::request_purge(&mut tx, pubkey, now).await?;
        }
        tx.commit().await?;
        if purge {
            self.purge_after_commit(pubkey).await;
        }
        Ok(outcome)
    }

    /// Store `profile` for the active registration `row` if `(updated_at, signature)` is
    /// greater than the stored pair; a registration without a stored profile has signature
    /// "". A private profile deactivates the registration.
    async fn apply_profile(
        conn: &mut SqliteConnection,
        pubkey: &Pubkey,
        row: &RegistrationRow,
        profile: &Profile,
        now: i64,
    ) -> Result<ChangeOutcome, ChangeError> {
        let requested = row
            .requested_visibility
            .parse::<Visibility>()
            .unwrap_or(Visibility::Listed);
        let mut outcome = ChangeOutcome {
            was_active: true,
            is_active: true,
            visibility: if row.visibility == "public" {
                Visibility::Public
            } else {
                Visibility::Listed
            },
            registered_at: row.registered_at,
            profile_stored: false,
        };
        let updated_at = to_i64(profile.updated_at);
        let stored = (
            row.profile_updated_at,
            row.profile_signature.clone().unwrap_or_default(),
        );
        if (updated_at, profile.signature.clone()) <= stored {
            return Ok(outcome);
        }
        outcome.profile_stored = true;

        if profile.visibility == Visibility::Private {
            Self::deactivate(conn, pubkey, now).await?;
            sqlx::query("UPDATE registrations SET profile_updated_at = ?2 WHERE pubkey = ?1")
                .bind(pubkey)
                .bind(updated_at)
                .execute(conn)
                .await?;
            outcome.is_active = false;
            outcome.visibility = Visibility::Listed;
            return Ok(outcome);
        }

        outcome.visibility = effective_visibility(requested, Some(profile.visibility));
        sqlx::query(
            "UPDATE registrations
             SET display_name = ?2, bio = ?3, avatar_hash = ?4, profile_visibility = ?5,
                 visibility = ?6, profile_updated_at = ?7, profile_signature = ?8,
                 last_seen = ?9
             WHERE pubkey = ?1",
        )
        .bind(pubkey)
        .bind(&profile.display_name)
        .bind(&profile.bio)
        .bind(&profile.avatar_hash)
        .bind(profile.visibility.to_string())
        .bind(outcome.visibility.to_string())
        .bind(updated_at)
        .bind(&profile.signature)
        .bind(now)
        .execute(conn)
        .await?;
        Ok(outcome)
    }

    /// Store the device NodeIds of an announcement that passed
    /// `verify_linked_devices_announcement`, for an active registration.
    ///
    /// A stored list is replaced only under the rule of
    /// `protocol::announcement_replaces`. If the announcement removes the registering device, its NodeId is
    /// cleared, so only the devices of the list are dialed.
    pub async fn cache_announcement(
        &self,
        announcement: &LinkedDevicesAnnouncement,
    ) -> Result<AnnouncementOutcome, ChangeError> {
        let mut tx = self.begin_write().await?;
        let row = Self::load_active_row(&mut tx, &announcement.master_pubkey).await?;
        let version = to_i64(announcement.version);
        // `announcement_version` is 0 while no list is stored.
        if row.announcement_version > 0
            && !announcement_replaces(
                (announcement.version, &announcement.signature),
                (
                    row.announcement_version as u64,
                    &row.announcement_signature.clone().unwrap_or_default(),
                ),
                now_millis(),
            )
        {
            return Ok(AnnouncementOutcome::NotNewer);
        }
        let node_ids: Vec<&Pubkey> = announcement.devices.iter().map(|d| &d.node_id).collect();
        sqlx::query(
            "UPDATE registrations SET device_node_ids_json = ?2, announcement_version = ?3,
                 announcement_signature = ?4
             WHERE pubkey = ?1",
        )
        .bind(&announcement.master_pubkey)
        .bind(serde_json::to_string(&node_ids)?)
        .bind(version)
        .bind(&announcement.signature)
        .execute(&mut *tx)
        .await?;
        if !announcement.removed.is_empty() {
            sqlx::query(
                "UPDATE registrations SET transport_node_id = NULL
                 WHERE pubkey = ?1 AND transport_node_id IN (SELECT value FROM json_each(?2))",
            )
            .bind(&announcement.master_pubkey)
            .bind(serde_json::to_string(&announcement.removed)?)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(AnnouncementOutcome::Stored)
    }

    /// The NodeIds known for an active registration: the registering device first, then
    /// the devices of the newest announcement. `None` if no active registration exists.
    pub async fn get_device_node_ids(
        &self,
        pubkey: &Pubkey,
    ) -> anyhow::Result<Option<Vec<Pubkey>>> {
        let row: Option<(Option<Pubkey>, Option<String>)> = sqlx::query_as(
            "SELECT transport_node_id, device_node_ids_json FROM registrations
             WHERE pubkey = ?1 AND is_active = 1",
        )
        .bind(pubkey)
        .fetch_optional(&self.pool)
        .await?;
        let Some((transport_node_id, device_node_ids_json)) = row else {
            return Ok(None);
        };
        let mut node_ids: Vec<Pubkey> = transport_node_id.into_iter().collect();
        if let Some(json) = device_node_ids_json {
            for node_id in serde_json::from_str::<Vec<Pubkey>>(&json)? {
                if !node_ids.contains(&node_id) {
                    node_ids.push(node_id);
                }
            }
        }
        Ok(Some(node_ids))
    }

    /// `Some(transport_node_id)` if `pubkey` has an active registration with public
    /// visibility (the condition for a gossip subscription), else `None`.
    pub async fn get_subscription_target(
        &self,
        pubkey: &Pubkey,
    ) -> anyhow::Result<Option<Option<Pubkey>>> {
        let row: Option<Option<Pubkey>> = sqlx::query_scalar(
            "SELECT transport_node_id FROM registrations
             WHERE pubkey = ?1 AND is_active = 1 AND visibility = 'public'",
        )
        .bind(pubkey)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Record that a sync with a device of `pubkey` completed at `now` (ms): sets
    /// `last_synced_at`, and `last_active_at` for `expire_inactive_registrations`.
    pub async fn record_sync_completed(&self, pubkey: &Pubkey, now: i64) -> anyhow::Result<()> {
        sqlx::query(
            "UPDATE registrations SET last_synced_at = ?2, last_active_at = ?2
             WHERE pubkey = ?1 AND is_active = 1",
        )
        .bind(pubkey)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `last_synced_at` of the active registration of `pubkey`; 0 if it has none.
    #[cfg(test)]
    pub async fn get_last_synced_at(&self, pubkey: &Pubkey) -> anyhow::Result<i64> {
        let value: Option<i64> = sqlx::query_scalar(
            "SELECT last_synced_at FROM registrations WHERE pubkey = ?1 AND is_active = 1",
        )
        .bind(pubkey)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value.unwrap_or(0))
    }

    pub async fn get_active_public_pubkeys(&self) -> anyhow::Result<Vec<Pubkey>> {
        let rows = sqlx::query_scalar::<_, Pubkey>(
            "SELECT pubkey FROM registrations WHERE is_active = 1 AND visibility = 'public'",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Whether `pubkey` has an active registration.
    pub async fn is_registered(&self, pubkey: &Pubkey) -> anyhow::Result<bool> {
        let active: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM registrations WHERE pubkey = ?1 AND is_active = 1",
        )
        .bind(pubkey)
        .fetch_one(&self.pool)
        .await?;
        Ok(active)
    }

    pub async fn registration_count(&self) -> anyhow::Result<i64> {
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM registrations WHERE is_active = 1")
                .fetch_one(&self.pool)
                .await?;
        Ok(count)
    }

    // --- Posts ---

    /// True if `author` has an active registration with public visibility.
    async fn is_active_public(
        conn: &mut SqliteConnection,
        author: &Pubkey,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM registrations
             WHERE pubkey = ?1 AND is_active = 1 AND visibility = 'public'",
        )
        .bind(author)
        .fetch_one(conn)
        .await
    }

    /// Insert verified posts of `author` in one transaction.
    ///
    /// Nothing is inserted unless `author` has an active public registration. A post is
    /// skipped if its author differs from `author`, a tombstone exists for its id, the
    /// operator removed it (`remove_post`), or it is already stored. If `author` then has more than `max_posts` posts, the oldest one is
    /// deleted, so the newest `max_posts` are kept. A post of `posts` deleted that way
    /// counts as `over_limit`, not as `stored`.
    pub async fn insert_posts(
        &self,
        author: &Pubkey,
        posts: &[Post],
        max_posts: u32,
    ) -> anyhow::Result<InsertCount> {
        let mut count = InsertCount::default();
        if posts.is_empty() {
            return Ok(count);
        }
        let now = to_i64(now_millis());
        let mut tx = self.begin_write().await?;
        if !Self::is_active_public(&mut tx, author).await? {
            return Ok(count);
        }
        let mut stored_total: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM posts WHERE author = ?1")
                .bind(author)
                .fetch_one(&mut *tx)
                .await?;

        // Posts of this call that are still stored.
        let mut inserted: HashSet<&Id> = HashSet::new();
        for post in posts.iter().filter(|p| p.author == author) {
            let media_json = if post.media.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&post.media)?)
            };
            let result = sqlx::query(
                "INSERT OR IGNORE INTO posts
                    (id, author, content, timestamp, media_json, reply_to, reply_to_author,
                     quote_of, quote_of_author, signature, indexed_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11
                 WHERE NOT EXISTS (SELECT 1 FROM post_tombstones WHERE author = ?2 AND id = ?1)
                   AND NOT EXISTS (SELECT 1 FROM removed_posts WHERE author = ?2 AND id = ?1)",
            )
            .bind(&post.id)
            .bind(&post.author)
            .bind(&post.content)
            .bind(to_i64(post.timestamp))
            .bind(&media_json)
            .bind(&post.reply_to)
            .bind(&post.reply_to_author)
            .bind(&post.quote_of)
            .bind(&post.quote_of_author)
            .bind(&post.signature)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            if result.rows_affected() == 0 {
                continue;
            }
            stored_total += 1;
            if stored_total > i64::from(max_posts) {
                let evicted: Option<Id> = sqlx::query_scalar(
                    "DELETE FROM posts WHERE seq = (
                         SELECT seq FROM posts WHERE author = ?1
                         ORDER BY timestamp ASC, id ASC LIMIT 1
                     ) RETURNING id",
                )
                .bind(author)
                .fetch_optional(&mut *tx)
                .await?;
                stored_total -= 1;
                if evicted.as_ref() == Some(&post.id) {
                    count.over_limit += 1;
                    continue;
                }
                if let Some(evicted) = evicted
                    && inserted.remove(&evicted)
                {
                    count.stored -= 1;
                    count.over_limit += 1;
                }
            }
            inserted.insert(&post.id);
            count.stored += 1;
        }
        tx.commit().await?;
        Ok(count)
    }

    /// Record that `author` deleted the posts `ids`, and delete those posts, in one
    /// transaction. Of the deletions of `author`, the newest `max_tombstones_per_user`
    /// are kept. Returns the number of posts deleted.
    ///
    /// Nothing is changed unless `author` has an active public registration.
    pub async fn apply_tombstones(&self, author: &Pubkey, ids: &[Id]) -> anyhow::Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = to_i64(now_millis());
        let mut tx = self.begin_write().await?;
        if !Self::is_active_public(&mut tx, author).await? {
            return Ok(0);
        }
        let mut deleted = 0;
        for id in ids {
            sqlx::query(
                "INSERT OR IGNORE INTO post_tombstones (author, id, deleted_at)
                 VALUES (?1, ?2, ?3)",
            )
            .bind(author)
            .bind(id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            deleted += sqlx::query("DELETE FROM posts WHERE author = ?1 AND id = ?2")
                .bind(author)
                .bind(id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        }
        Self::trim_tombstones(
            &mut tx,
            TRIM_POST_TOMBSTONES_SQL,
            author,
            self.limits.max_tombstones_per_user,
        )
        .await?;
        tx.commit().await?;
        Ok(deleted)
    }

    /// Run `sql` (`TRIM_POST_TOMBSTONES_SQL` or `TRIM_INTERACTION_TOMBSTONES_SQL`) for
    /// `author`, keeping their newest `max` deletions.
    async fn trim_tombstones(
        conn: &mut SqliteConnection,
        sql: &'static str,
        author: &Pubkey,
        max: u32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(sql)
            .bind(author)
            .bind(i64::from(max))
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Delete posts and interactions with a timestamp below `before_ms`.
    /// Returns the numbers of deleted posts and interactions.
    pub async fn prune_older_than(&self, before_ms: i64) -> anyhow::Result<(u64, u64)> {
        let posts = self
            .delete_in_batches(
                "DELETE FROM posts WHERE seq IN
                     (SELECT seq FROM posts WHERE timestamp < ?1 LIMIT ?2)",
                before_ms,
                None,
            )
            .await?;
        let interactions = self
            .delete_in_batches(
                "DELETE FROM interactions WHERE rowid IN
                     (SELECT rowid FROM interactions WHERE timestamp < ?1 LIMIT ?2)",
                before_ms,
                None,
            )
            .await?;
        Ok((posts, interactions))
    }

    /// Run `sql` (bound to `before_ms`, `PRUNE_BATCH` and, if given, `author`) in one
    /// write transaction per batch until it deletes fewer than `PRUNE_BATCH` rows, so other
    /// writers wait for one batch at most. Returns the number of deleted rows.
    async fn delete_in_batches(
        &self,
        sql: &'static str,
        before_ms: i64,
        author: Option<&Pubkey>,
    ) -> anyhow::Result<u64> {
        let mut total = 0;
        loop {
            let mut tx = self.begin_write().await?;
            let mut query = sqlx::query(sql).bind(before_ms).bind(PRUNE_BATCH);
            if let Some(author) = author {
                query = query.bind(author);
            }
            let deleted = query.execute(&mut *tx).await?.rows_affected();
            tx.commit().await?;
            total += deleted;
            if deleted < PRUNE_BATCH as u64 {
                return Ok(total);
            }
        }
    }

    /// The post `(author, id)`, if its author has an active public registration.
    pub async fn get_post(&self, author: &Pubkey, id: &Id) -> anyhow::Result<Option<Post>> {
        let sql = format!(
            "SELECT p.* FROM posts p {PUBLIC_AUTHOR_JOIN} WHERE p.author = ?1 AND p.id = ?2"
        );
        let post = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(author)
            .bind(id)
            .try_map(post_from_row)
            .fetch_optional(&self.pool)
            .await?;
        Ok(post)
    }

    /// Posts of `pubkey`, newest first, from `before` on. Empty unless `pubkey` has an
    /// active public registration.
    pub async fn get_user_posts(
        &self,
        pubkey: &Pubkey,
        limit: i64,
        before: Option<&PageStart>,
    ) -> anyhow::Result<Vec<Post>> {
        let (before, before_id) = PageStart::bounds(before);
        let sql = format!(
            "SELECT p.* FROM posts p {PUBLIC_AUTHOR_JOIN}
             WHERE p.author = ?1 AND (p.timestamp, p.id) < (?2, ?4)
             ORDER BY p.timestamp DESC, p.id DESC LIMIT ?3"
        );
        let posts = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(pubkey)
            .bind(before)
            .bind(limit)
            .bind(before_id)
            .try_map(post_from_row)
            .fetch_all(&self.pool)
            .await?;
        Ok(posts)
    }

    /// Posts of authors with an active public registration, newest first, from `before`
    /// on. `authors` restricts the result to those authors.
    pub async fn get_feed(
        &self,
        limit: i64,
        before: Option<&PageStart>,
        authors: Option<&[Pubkey]>,
    ) -> anyhow::Result<Vec<Post>> {
        let (before, before_id) = PageStart::bounds(before);
        let posts = match authors {
            Some([]) => vec![],
            Some(authors) => {
                let sql = format!(
                    "SELECT p.* FROM posts p {PUBLIC_AUTHOR_JOIN}
                     WHERE (p.timestamp, p.id) < (?1, ?4)
                       AND p.author IN (SELECT value FROM json_each(?3))
                     ORDER BY p.timestamp DESC, p.id DESC LIMIT ?2"
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(before)
                    .bind(limit)
                    .bind(serde_json::to_string(authors)?)
                    .bind(before_id)
                    .try_map(post_from_row)
                    .fetch_all(&self.pool)
                    .await?
            }
            None => {
                let sql = format!(
                    "SELECT p.* FROM posts p {PUBLIC_AUTHOR_JOIN}
                     WHERE (p.timestamp, p.id) < (?1, ?3)
                     ORDER BY p.timestamp DESC, p.id DESC LIMIT ?2"
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(before)
                    .bind(limit)
                    .bind(before_id)
                    .try_map(post_from_row)
                    .fetch_all(&self.pool)
                    .await?
            }
        };
        Ok(posts)
    }

    /// Full-text search. `fts_query` must come from `content::fts_query`.
    ///
    /// Only the `MAX_SEARCH_COUNT` most recently stored matches are considered: they are
    /// sorted by timestamp and paged, so one query sorts at most that many rows, and an
    /// `offset` past them returns nothing. The returned total counts at most
    /// `MAX_SEARCH_COUNT` matches.
    pub async fn search_posts(
        &self,
        fts_query: &str,
        limit: i64,
        offset: i64,
    ) -> anyhow::Result<(Vec<Post>, i64)> {
        let count_sql = format!(
            "SELECT COUNT(*) FROM (
                 SELECT 1 FROM posts_fts f JOIN posts p ON f.rowid = p.seq {PUBLIC_AUTHOR_JOIN}
                 WHERE f.content MATCH ?1 LIMIT ?2
             )"
        );
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(count_sql))
            .bind(fts_query)
            .bind(MAX_SEARCH_COUNT)
            .fetch_one(&self.pool)
            .await?;

        if offset >= MAX_SEARCH_COUNT {
            return Ok((Vec::new(), count));
        }
        let sql = format!(
            "SELECT p.* FROM (
                 SELECT f.rowid AS seq FROM posts_fts f
                 WHERE f.content MATCH ?1 ORDER BY f.rowid DESC LIMIT ?4
             ) m
             JOIN posts p ON p.seq = m.seq {PUBLIC_AUTHOR_JOIN}
             ORDER BY p.timestamp DESC, p.id DESC LIMIT ?2 OFFSET ?3"
        );
        let posts = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(fts_query)
            .bind(limit)
            .bind(offset)
            .bind(MAX_SEARCH_COUNT)
            .try_map(post_from_row)
            .fetch_all(&self.pool)
            .await?;

        Ok((posts, count))
    }

    pub async fn total_post_count(&self) -> anyhow::Result<i64> {
        let sql = format!("SELECT COUNT(*) FROM posts p {PUBLIC_AUTHOR_JOIN}");
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    /// Author, content and timestamp of each post with `timestamp >= since_ms` whose
    /// content contains `#` and whose author has an active public registration.
    pub fn hashtag_posts_since(
        &self,
        since_ms: i64,
    ) -> impl Stream<Item = Result<(Pubkey, String, i64), sqlx::Error>> + Send + '_ {
        sqlx::query_as::<_, (Pubkey, String, i64)>(
            "SELECT p.author, p.content, p.timestamp FROM posts p
             JOIN registrations r ON r.pubkey = p.author AND r.is_active = 1 AND r.visibility = 'public'
             WHERE p.timestamp >= ?1 AND instr(p.content, '#') > 0",
        )
        .bind(since_ms)
        .fetch(&self.pool)
    }

    // --- Interactions ---

    /// Insert verified interactions of `author` in one transaction.
    ///
    /// Nothing is inserted unless `author` has an active public registration. An
    /// interaction is skipped if its author differs from `author`, it is already stored, or
    /// a deletion of it is stored. If `author` then has more than
    /// `max_interactions_per_user` interactions, the oldest one is deleted, as
    /// `insert_posts` does for posts. An interaction of `interactions` deleted that way
    /// counts as `over_limit`, not as `stored`.
    pub async fn insert_interactions(
        &self,
        author: &Pubkey,
        interactions: &[Interaction],
    ) -> anyhow::Result<InsertCount> {
        let mut count = InsertCount::default();
        if interactions.is_empty() {
            return Ok(count);
        }
        let max = i64::from(self.limits.max_interactions_per_user);
        let now = to_i64(now_millis());
        let mut tx = self.begin_write().await?;
        if !Self::is_active_public(&mut tx, author).await? {
            return Ok(count);
        }
        let mut stored_total: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM interactions WHERE author = ?1")
                .bind(author)
                .fetch_one(&mut *tx)
                .await?;
        // Interactions of this call that are still stored.
        let mut inserted: HashSet<&Id> = HashSet::new();
        for interaction in interactions.iter().filter(|i| i.author == author) {
            let result = sqlx::query(
                "INSERT OR IGNORE INTO interactions
                    (id, author, kind, target_post_id, target_author, timestamp, signature, indexed_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8
                 WHERE NOT EXISTS (
                     SELECT 1 FROM interaction_tombstones WHERE author = ?2 AND id = ?1
                 )",
            )
            .bind(&interaction.id)
            .bind(&interaction.author)
            .bind(interaction_kind_str(interaction.kind))
            .bind(&interaction.target_post_id)
            .bind(&interaction.target_author)
            .bind(to_i64(interaction.timestamp))
            .bind(&interaction.signature)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            if result.rows_affected() == 0 {
                continue;
            }
            stored_total += 1;
            if stored_total > max {
                let evicted: Option<Id> = sqlx::query_scalar(
                    "DELETE FROM interactions WHERE rowid = (
                         SELECT rowid FROM interactions WHERE author = ?1
                         ORDER BY timestamp ASC, id ASC LIMIT 1
                     ) RETURNING id",
                )
                .bind(author)
                .fetch_optional(&mut *tx)
                .await?;
                stored_total -= 1;
                if evicted.as_ref() == Some(&interaction.id) {
                    count.over_limit += 1;
                    continue;
                }
                if let Some(evicted) = evicted
                    && inserted.remove(&evicted)
                {
                    count.stored -= 1;
                    count.over_limit += 1;
                }
            }
            inserted.insert(&interaction.id);
            count.stored += 1;
        }
        tx.commit().await?;
        Ok(count)
    }

    /// Record that `author` deleted the interaction `id`, and delete it, in one
    /// transaction. Of the interaction deletions of `author`, the newest
    /// `max_tombstones_per_user` are kept. Returns `true` if a stored interaction was
    /// deleted.
    ///
    /// Nothing is changed unless `author` has an active public registration.
    pub async fn delete_interaction(&self, id: &Id, author: &Pubkey) -> anyhow::Result<bool> {
        let mut tx = self.begin_write().await?;
        if !Self::is_active_public(&mut tx, author).await? {
            return Ok(false);
        }
        sqlx::query(
            "INSERT OR IGNORE INTO interaction_tombstones (author, id, deleted_at)
             VALUES (?1, ?2, ?3)",
        )
        .bind(author)
        .bind(id)
        .bind(to_i64(now_millis()))
        .execute(&mut *tx)
        .await?;
        let result = sqlx::query("DELETE FROM interactions WHERE id = ?1 AND author = ?2")
            .bind(id)
            .bind(author)
            .execute(&mut *tx)
            .await?;
        Self::trim_tombstones(
            &mut tx,
            TRIM_INTERACTION_TOMBSTONES_SQL,
            author,
            self.limits.max_tombstones_per_user,
        )
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }

    /// Delete the interactions of `author` with a timestamp at or after `since` whose id is
    /// not in `ids`: the interaction set of that window that one device of the author
    /// sent in a sync. Returns the number deleted.
    ///
    /// No tombstone is recorded. A device can lack interactions that another device of
    /// the author made and has not copied to it yet; a later sync from a device that holds
    /// them stores them again. Only a signed deletion records a tombstone.
    pub async fn delete_interactions_not_in(
        &self,
        author: &Pubkey,
        since: u64,
        ids: &[Id],
    ) -> anyhow::Result<u64> {
        let ids_json = serde_json::to_string(ids)?;
        let mut tx = self.begin_write().await?;
        let result = sqlx::query(
            "DELETE FROM interactions WHERE author = ?1 AND timestamp >= ?2
             AND id NOT IN (SELECT value FROM json_each(?3))",
        )
        .bind(author)
        .bind(to_i64(since))
        .bind(&ids_json)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected())
    }

    /// Interactions on the post `(target_author, target_post_id)`, newest first, and the
    /// number of distinct authors with a `Like` among all of them. `None` if the post is
    /// not stored or its author has no active public registration.
    pub async fn get_post_interactions(
        &self,
        target_author: &Pubkey,
        target_post_id: &Id,
        limit: i64,
    ) -> anyhow::Result<Option<(Vec<Interaction>, i64)>> {
        if self
            .get_post(target_author, target_post_id)
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let interactions = sqlx::query(
            "SELECT i.* FROM interactions i
             JOIN registrations r ON r.pubkey = i.author AND r.is_active = 1 AND r.visibility = 'public'
             WHERE i.target_author = ?1 AND i.target_post_id = ?2
             ORDER BY i.timestamp DESC, i.id DESC LIMIT ?3",
        )
        .bind(target_author)
        .bind(target_post_id)
        .bind(limit)
        .try_map(interaction_from_row)
        .fetch_all(&self.pool)
        .await?;
        let like_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(DISTINCT i.author) FROM interactions i
             JOIN registrations r ON r.pubkey = i.author AND r.is_active = 1 AND r.visibility = 'public'
             WHERE i.target_author = ?1 AND i.target_post_id = ?2 AND i.kind = 'Like'",
        )
        .bind(target_author)
        .bind(target_post_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(Some((interactions, like_count)))
    }

    /// Like, repost, reply and quote counts for a batch of posts, in one query.
    /// Keys are `(author, post_id)`; posts whose counts are all zero are omitted.
    pub async fn get_post_stats_batch(
        &self,
        posts: &[(&Pubkey, &Id)],
    ) -> anyhow::Result<HashMap<(Pubkey, Id), PostStats>> {
        let mut stats = HashMap::new();
        if posts.is_empty() {
            return Ok(stats);
        }
        let rows: Vec<(Pubkey, Id, i64, i64, i64, i64)> = sqlx::query_as(POST_STATS_SQL)
            .bind(serde_json::to_string(posts)?)
            .fetch_all(&self.pool)
            .await?;

        for (author, id, likes, reposts, replies, quotes) in rows {
            let post_stats = PostStats {
                likes,
                reposts,
                replies,
                quotes,
            };
            if !post_stats.is_empty() {
                stats.insert((author, id), post_stats);
            }
        }
        Ok(stats)
    }

    // --- Users ---

    const USER_INFO_SELECT: &'static str =
        "SELECT r.pubkey, r.display_name, r.bio, r.avatar_hash, r.visibility, r.registered_at,
                (SELECT COUNT(*) FROM posts p WHERE p.author = r.pubkey) AS post_count,
                (SELECT MAX(p.timestamp) FROM posts p WHERE p.author = r.pubkey) AS latest_post_at,
                r.transport_node_id
         FROM registrations r WHERE r.is_active = 1";

    /// Active registrations ordered by last activity, and their total number.
    pub async fn list_users(
        &self,
        limit: i64,
        offset: i64,
    ) -> anyhow::Result<(Vec<ServerUser>, i64)> {
        let total = self.registration_count().await?;
        let sql = format!(
            "{} ORDER BY r.last_seen DESC, r.pubkey LIMIT ?1 OFFSET ?2",
            Self::USER_INFO_SELECT
        );
        let users = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(limit)
            .bind(offset)
            .try_map(user_from_row)
            .fetch_all(&self.pool)
            .await?;
        Ok((users, total))
    }

    /// Active registrations whose display name contains `query` as a substring.
    pub async fn search_users(&self, query: &str, limit: i64) -> anyhow::Result<Vec<ServerUser>> {
        let pattern = format!("%{}%", escape_like(query));
        let sql = format!(
            "{} AND r.display_name LIKE ?1 ESCAPE '\\'
             ORDER BY r.last_seen DESC, r.pubkey LIMIT ?2",
            Self::USER_INFO_SELECT
        );
        let users = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&pattern)
            .bind(limit)
            .try_map(user_from_row)
            .fetch_all(&self.pool)
            .await?;
        Ok(users)
    }

    pub async fn get_user_info(&self, pubkey: &Pubkey) -> anyhow::Result<Option<ServerUser>> {
        let sql = format!("{} AND r.pubkey = ?1", Self::USER_INFO_SELECT);
        let user = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(pubkey)
            .try_map(user_from_row)
            .fetch_optional(&self.pool)
            .await?;
        Ok(user)
    }

    // --- Trending ---

    pub async fn get_trending_hashtags(&self, limit: i64) -> anyhow::Result<Vec<TrendingHashtag>> {
        let tags = sqlx::query("SELECT * FROM trending_hashtags ORDER BY score DESC, tag LIMIT ?1")
            .bind(limit)
            .try_map(trending_from_row)
            .fetch_all(&self.pool)
            .await?;
        Ok(tags)
    }

    /// Replace the trending table with `tags` in one transaction.
    pub async fn update_trending(&self, tags: &[TrendingHashtag]) -> anyhow::Result<()> {
        let mut tx = self.begin_write().await?;
        sqlx::query("DELETE FROM trending_hashtags")
            .execute(&mut *tx)
            .await?;
        for tag in tags {
            sqlx::query(
                "INSERT INTO trending_hashtags (tag, post_count, unique_authors, latest_post_at, score, computed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .bind(&tag.tag)
            .bind(tag.post_count)
            .bind(tag.unique_authors)
            .bind(tag.latest_post_at)
            .bind(tag.score)
            .bind(tag.computed_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    // --- Sync ---

    /// The values a `SyncRequest` for `author` carries, read in one transaction.
    ///
    /// `since` is the latest of `min_timestamp` (the retention floor), the timestamp of the
    /// oldest of the newest `max_posts` stored posts, and the timestamp of the oldest of the
    /// newest `max_interactions_per_user` stored interactions: at a limit, an older post or
    /// interaction would be removed again by `insert_posts` or `insert_interactions`, so it
    /// is not requested, and the counts sent match those of the responding device. The
    /// tombstone count is bounded by `max_tombstones_per_user`, so counting it reads at
    /// most that many index entries.
    pub async fn get_sync_cursor(
        &self,
        author: &Pubkey,
        min_timestamp: u64,
        max_posts: u32,
    ) -> anyhow::Result<SyncCursor> {
        let mut tx = self.pool.begin().await?;
        let mut posts: Vec<(Id, i64)> = sqlx::query_as(
            "SELECT id, timestamp FROM posts WHERE author = ?1 ORDER BY timestamp DESC, id DESC",
        )
        .bind(author)
        .fetch_all(&mut *tx)
        .await?;
        let limit_floor = (max_posts as usize)
            .checked_sub(1)
            .and_then(|index| posts.get(index))
            .map_or(0, |(_, timestamp)| to_u64(*timestamp));
        let interaction_floor: Option<i64> = match self.limits.max_interactions_per_user {
            0 => None,
            max => {
                sqlx::query_scalar(
                    "SELECT timestamp FROM interactions WHERE author = ?1
                     ORDER BY timestamp DESC LIMIT 1 OFFSET ?2",
                )
                .bind(author)
                .bind(i64::from(max) - 1)
                .fetch_optional(&mut *tx)
                .await?
            }
        };
        let since = min_timestamp
            .max(limit_floor)
            .max(interaction_floor.map_or(0, to_u64));
        posts.retain(|(_, timestamp)| to_u64(*timestamp) >= since);
        let (interaction_count, newest_interaction): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(MAX(timestamp), 0) FROM interactions
             WHERE author = ?1 AND timestamp >= ?2",
        )
        .bind(author)
        .bind(to_i64(since))
        .fetch_one(&mut *tx)
        .await?;
        let tombstone_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM post_tombstones WHERE author = ?1")
                .bind(author)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;

        Ok(SyncCursor {
            since,
            newest_post_timestamp: posts.first().map_or(0, |(_, ts)| to_u64(*ts)),
            post_ids: posts.into_iter().map(|(id, _)| id).collect(),
            interaction_count: to_u64(interaction_count),
            newest_interaction_timestamp: to_u64(newest_interaction),
            tombstone_count: to_u64(tombstone_count),
        })
    }
}
