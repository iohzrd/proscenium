use crate::error::AppError;
use protocol::{Profile, Pubkey, Visibility};
use sqlx::Row;

use super::Storage;

impl Storage {
    /// Insert or replace the profile stored under `pubkey`.
    /// An existing row is replaced only if `(updated_at, signature)` of `profile` is greater
    /// than the stored pair, so two profiles with the same `updated_at` leave the same row
    /// whatever their arrival order. An avatar the new profile replaces is marked for
    /// removal unless something else stored names it
    /// (`mark_unreferenced_media_for_removal`). Returns `true` if a row was written.
    pub async fn save_profile(&self, pubkey: &Pubkey, profile: &Profile) -> Result<bool, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let old_avatar: Option<String> =
            sqlx::query_scalar("SELECT avatar_hash FROM profiles WHERE pubkey=?1")
                .bind(pubkey)
                .fetch_optional(&mut *tx)
                .await?
                .flatten();
        let result = sqlx::query(
            "INSERT INTO profiles (pubkey, display_name, bio, avatar_hash, avatar_ticket, visibility, signature, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(pubkey) DO UPDATE SET display_name=?2, bio=?3, avatar_hash=?4, avatar_ticket=?5, visibility=?6, signature=?7, updated_at=?8
             WHERE excluded.updated_at > profiles.updated_at
                OR (excluded.updated_at = profiles.updated_at
                    AND excluded.signature > profiles.signature)",
        )
        .bind(pubkey)
        .bind(&profile.display_name)
        .bind(&profile.bio)
        .bind(&profile.avatar_hash)
        .bind(&profile.avatar_ticket)
        .bind(profile.visibility.to_string())
        .bind(&profile.signature)
        .bind(profile.updated_at as i64)
        .execute(&mut *tx)
        .await?;
        let written = result.rows_affected() > 0;
        if written && let Some(old) = old_avatar {
            Self::mark_unreferenced_media_for_removal(&mut tx, &[old]).await?;
        }
        tx.commit().await?;
        Ok(written)
    }

    /// Record that a device of `pubkey` sent its profile with Public visibility at `now`,
    /// in a sync summary. Does nothing unless the stored profile of `pubkey` is Public.
    pub async fn confirm_public_profile(&self, pubkey: &Pubkey, now: u64) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE profiles SET public_confirmed_at = ?2 WHERE pubkey = ?1 AND visibility = 'public'",
        )
        .bind(pubkey)
        .bind(i64::try_from(now).unwrap_or(i64::MAX))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Last time recorded by `confirm_public_profile` for `pubkey`; 0 if none.
    pub async fn get_public_confirmed_at(&self, pubkey: &Pubkey) -> Result<u64, AppError> {
        let at: Option<i64> =
            sqlx::query_scalar("SELECT public_confirmed_at FROM profiles WHERE pubkey = ?1")
                .bind(pubkey)
                .fetch_optional(&self.pool)
                .await?;
        Ok(at.map_or(0, |at| u64::try_from(at).unwrap_or(0)))
    }

    pub async fn get_profile(&self, pubkey: &Pubkey) -> Result<Option<Profile>, AppError> {
        let row = sqlx::query(
            "SELECT display_name, bio, avatar_hash, avatar_ticket, visibility, signature, updated_at FROM profiles WHERE pubkey=?1",
        )
        .bind(pubkey)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| profile_from_row(&row, 0)).transpose()
    }

    /// The stored profile of each user in `pubkeys`, if any, and whether the user is
    /// blocked, in one query. The order follows `pubkeys`; a repeated pubkey is returned
    /// once.
    pub async fn get_profiles(
        &self,
        pubkeys: &[Pubkey],
    ) -> Result<Vec<(Pubkey, Option<Profile>, bool)>, AppError> {
        if pubkeys.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT p.display_name, p.bio, p.avatar_hash, p.avatar_ticket, p.visibility,
                    p.signature, p.updated_at, t.value, p.pubkey IS NOT NULL,
                    EXISTS(SELECT 1 FROM moderation
                        WHERE pubkey=t.value AND kind='block' AND state='active')
             FROM (SELECT value, MIN(key) AS first FROM json_each(?1) GROUP BY value) t
             LEFT JOIN profiles p ON p.pubkey=t.value
             ORDER BY t.first",
        )
        .bind(serde_json::to_string(pubkeys)?)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let profile = if row.get::<bool, _>(8) {
                    Some(profile_from_row(row, 0)?)
                } else {
                    None
                };
                Ok((row.get(7), profile, row.get(9)))
            })
            .collect()
    }

    /// Number of follower rows `get_followers(me)` returns, without loading them.
    pub async fn count_followers(&self, me: &Pubkey) -> Result<u64, AppError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM social_graph WHERE followee=?1 AND first_seen IS NOT NULL",
        )
        .bind(me)
        .fetch_one(&self.pool)
        .await?;
        Ok(count as u64)
    }
}

/// The profile in the seven columns of `row` from `first` on: display name, bio, avatar
/// hash, avatar ticket, visibility, signature and update time.
fn profile_from_row(row: &sqlx::sqlite::SqliteRow, first: usize) -> Result<Profile, AppError> {
    // An unknown stored value is an error; it is not read as `Public`.
    let visibility: String = row.get(first + 4);
    let visibility: Visibility = visibility.parse().map_err(AppError::Other)?;
    Ok(Profile {
        display_name: row.get(first),
        bio: row.get(first + 1),
        avatar_hash: row.get(first + 2),
        avatar_ticket: row.get(first + 3),
        visibility,
        updated_at: row.get::<i64, _>(first + 6) as u64,
        signature: row.get(first + 5),
    })
}
