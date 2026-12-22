use crate::error::AppError;
use protocol::{Id, Pubkey};
mod device_sync;
mod drafts;
mod follow_requests;
mod interactions;
mod linked_devices;
mod media;
mod messaging;
mod moderation;
mod notifications;
mod peer_identities;
mod posts;
mod preferences;
mod profiles;
mod servers;
mod social;
mod sync;
#[cfg(test)]
mod tests;
mod viewed_authors;

pub use follow_requests::{DirectApproval, FollowRequestOutcome};
pub use messaging::ReceivedDm;
pub use peer_identities::AnnouncementOutcome;
pub use social::RemoteListKind;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use std::path::Path;
use std::time::Duration;
pub use sync::TombstoneOutcome;
#[cfg(test)]
pub use viewed_authors::MAX_VIEWED_AUTHOR_ITEMS;

/// Largest number of rows one paged query returns.
pub const MAX_PAGE_SIZE: usize = 200;

/// Keyset pagination position: `(timestamp, id)` of the last row of the previous page.
/// Without an id the page starts at the next timestamp: the SQL row comparison
/// `(timestamp, id) < (?, NULL)` holds only for a smaller timestamp, and `>` only for a
/// greater one.
pub type Cursor<'a> = (u64, Option<&'a Id>);

/// `limit` capped at `MAX_PAGE_SIZE`, as a value for a SQL `LIMIT` parameter.
/// SQLite treats a negative `LIMIT` as no limit, so the cap also keeps the value non-negative.
fn page_limit(limit: usize) -> i64 {
    limit.min(MAX_PAGE_SIZE) as i64
}

/// A `u64` timestamp as a SQL integer parameter. Values above `i64::MAX` become `i64::MAX`.
fn sql_timestamp(timestamp: u64) -> i64 {
    i64::try_from(timestamp).unwrap_or(i64::MAX)
}

pub struct Storage {
    pool: SqlitePool,
}

impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage").finish()
    }
}

/// Tables that list the devices of the local identity: its linked devices, the NodeIds
/// removed from it, and the devices this device linked that have not synced yet.
const IDENTITY_DEVICE_TABLES: &[&str] =
    &["linked_devices", "removed_devices", "pending_link_devices"];

/// Preferences that `wipe_data_keep_devices` keeps: the highest version of the own device
/// lists, and the settings that limit what is shared with other users.
const KEPT_PREFERENCES: &[&str] = &[
    linked_devices::OWN_ANNOUNCEMENT_VERSION_KEY,
    crate::preferences::SHARE_FOLLOWS,
    crate::preferences::SHARE_FOLLOWERS,
];

/// What `wipe_tables_except` keeps of one table.
enum Kept<'a> {
    /// Every row.
    Table(&'a str),
    /// The rows whose `column` holds one of `values`.
    Rows {
        table: &'a str,
        column: &'a str,
        values: &'a [&'a str],
    },
}

impl Kept<'_> {
    fn table(&self) -> &str {
        match self {
            Kept::Table(table) | Kept::Rows { table, .. } => table,
        }
    }
}

impl Storage {
    /// Schema migrations in the order they apply, by name. A database that recorded a
    /// migration not listed here was made by an earlier schema history and is refused.
    const MIGRATIONS: &'static [(&'static str, &'static str)] = &[
        (
            "001_schema",
            include_str!("../../migrations/001_schema.sql"),
        ),
        (
            "002_notification_ids",
            include_str!("../../migrations/002_notification_ids.sql"),
        ),
        (
            "003_media_downloads",
            include_str!("../../migrations/003_media_downloads.sql"),
        ),
        (
            "004_follow_access",
            include_str!("../../migrations/004_follow_access.sql"),
        ),
        (
            "005_drafts",
            include_str!("../../migrations/005_drafts.sql"),
        ),
        (
            "006_dm_deletions",
            include_str!("../../migrations/006_dm_deletions.sql"),
        ),
        (
            "007_media_refs",
            include_str!("../../migrations/007_media_refs.sql"),
        ),
        (
            "008_identity_reference_indexes",
            include_str!("../../migrations/008_identity_reference_indexes.sql"),
        ),
        (
            "009_dm_failed",
            include_str!("../../migrations/009_dm_failed.sql"),
        ),
    ];

    pub async fn open(path: impl AsRef<Path>) -> Result<Self, AppError> {
        // `secure_delete` overwrites the content of deleted rows with zeros. With the WAL,
        // `synchronous=NORMAL` flushes at checkpoints rather than at every commit: a power
        // loss can undo the last commits but never corrupts the database, and each stored
        // post no longer waits for the disk.
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5))
            .pragma("secure_delete", "ON");

        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(opts)
            .await?;

        // Closed on failure, so that the file is released (and its write-ahead log
        // checkpointed) before `open` returns; `set_aside_database` may then move it.
        if let Err(e) = Self::run_migrations(&pool).await {
            pool.close().await;
            return Err(e);
        }
        Ok(Self { pool })
    }

    /// The connection pool, for tests that write rows directly.
    #[cfg(test)]
    pub(crate) fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Create an in-memory storage instance for testing.
    #[cfg(test)]
    pub async fn open_in_memory() -> Result<Self, AppError> {
        use std::str::FromStr;
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")?
            .foreign_keys(true)
            .pragma("secure_delete", "ON");
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;
        Self::run_migrations(&pool).await?;
        Ok(Self { pool })
    }

    /// Delete every row of every table except `schema_migrations`, in one transaction, then
    /// rebuild the database file (`VACUUM`) and copy the write-ahead log into it and
    /// truncate the log (`wal_checkpoint(TRUNCATE)`), so neither file keeps pages of the
    /// deleted rows.
    pub async fn wipe_all_data(&self) -> Result<(), AppError> {
        self.wipe_tables_except(&[]).await
    }

    /// `wipe_all_data` except `IDENTITY_DEVICE_TABLES`, the profile of `own_pubkey` and
    /// `KEPT_PREFERENCES`, for "Delete all data", which keeps the keys.
    ///
    /// Without the device rows the device would publish a device list that names only
    /// itself and refuse device sync with the other devices of the identity, which copy
    /// follows, messages and posts back. Without the profile row the app shows the profile
    /// setup form, whose defaults (Public, registration with the discovery server) would
    /// replace the profile on every device, and the device reads its visibility as Public
    /// until a device sync restores the row.
    pub async fn wipe_data_keep_devices(&self, own_pubkey: &Pubkey) -> Result<(), AppError> {
        let own_hex = own_pubkey.to_string();
        let own = [own_hex.as_str()];
        let mut kept: Vec<Kept<'_>> = IDENTITY_DEVICE_TABLES
            .iter()
            .map(|table| Kept::Table(table))
            .collect();
        kept.push(Kept::Rows {
            table: "profiles",
            column: "pubkey",
            values: &own,
        });
        // The index entry of the kept profile's avatar.
        kept.push(Kept::Rows {
            table: "media_refs",
            column: "owner",
            values: &own,
        });
        kept.push(Kept::Rows {
            table: "preferences",
            column: "key",
            values: KEPT_PREFERENCES,
        });
        self.wipe_tables_except(&kept).await
    }

    async fn wipe_tables_except(&self, kept: &[Kept<'_>]) -> Result<(), AppError> {
        // Read before the transaction starts: its first statement must be a write, because
        // a transaction that starts with a read fails with SQLITE_BUSY when it needs the
        // write lock after another connection has committed.
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema
             WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name != 'schema_migrations'",
        )
        .fetch_all(&self.pool)
        .await?;

        let mut tx = self.pool.begin().await?;
        // Foreign keys are checked at commit, after every delete, so the order of the
        // deletes does not matter.
        sqlx::query("PRAGMA defer_foreign_keys = ON")
            .execute(&mut *tx)
            .await?;
        for table in tables {
            let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
            // Table names come from `sqlite_schema`, which only migrations write; column
            // names are constants of this module.
            match kept.iter().find(|k| k.table() == table) {
                Some(Kept::Table(_)) => {}
                Some(Kept::Rows { column, values, .. }) => {
                    let placeholders = vec!["?"; values.len()].join(", ");
                    let sql = format!(
                        "DELETE FROM {} WHERE {} NOT IN ({placeholders})",
                        quote(&table),
                        quote(column)
                    );
                    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
                    for value in *values {
                        query = query.bind(*value);
                    }
                    query.execute(&mut *tx).await?;
                }
                None => {
                    let sql = format!("DELETE FROM {}", quote(&table));
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .execute(&mut *tx)
                        .await?;
                }
            }
        }
        tx.commit().await?;

        sqlx::query("VACUUM").execute(&self.pool).await?;
        // Result row: (busy, WAL frames, frames checkpointed). `busy` is 1 if another
        // connection prevented the checkpoint from completing.
        let (busy, _, _): (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
            .fetch_one(&self.pool)
            .await?;
        if busy != 0 {
            log::warn!("[storage] the write-ahead log was not truncated after the wipe");
        }
        Ok(())
    }

    async fn run_migrations(pool: &SqlitePool) -> Result<(), AppError> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                name TEXT PRIMARY KEY,
                -- Unix ms
                applied_at INTEGER NOT NULL
            )",
        )
        .execute(pool)
        .await?;

        let applied: Vec<String> = sqlx::query_scalar("SELECT name FROM schema_migrations")
            .fetch_all(pool)
            .await?;
        if applied
            .iter()
            .any(|name| !Self::MIGRATIONS.iter().any(|(known, _)| known == name))
        {
            return Err(AppError::OutdatedDatabase);
        }

        for (name, sql) in Self::MIGRATIONS {
            let already_applied: bool =
                sqlx::query_scalar("SELECT COUNT(*) > 0 FROM schema_migrations WHERE name=?1")
                    .bind(name)
                    .fetch_one(pool)
                    .await?;
            if !already_applied {
                log::info!("[storage] applying migration: {name}");
                // One transaction per migration: the statements and the bookkeeping row
                // are applied together or not at all.
                let mut tx = pool.begin().await?;
                sqlx::raw_sql(sqlx::AssertSqlSafe(*sql))
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("INSERT INTO schema_migrations (name, applied_at) VALUES (?1, ?2)")
                    .bind(name)
                    .bind(protocol::now_millis() as i64)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
        }
        Ok(())
    }
}
