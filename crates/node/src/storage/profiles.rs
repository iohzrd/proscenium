use crate::error::AppError;
use protocol::{Profile, Pubkey, Visibility};
use sqlx::Row;

use super::Storage;

impl Storage {
    /// Insert or replace the profile stored under `pubkey`.
    /// An existing row is replaced only if `(updated_at, signature)` of `profile` is greater
    /// than the stored pair, so two profiles with the same `updated_at` leave the same row
    /// whatever their arrival order. Returns `true` if a row was written.
    pub async fn save_profile(&self, pubkey: &Pubkey, profile: &Profile) -> Result<bool, AppError> {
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
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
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
        match row {
            Some(row) => {
                // An unknown stored value is an error; it is not read as `Public`.
                let vis_str: String = row.get(4);
                let visibility: Visibility = vis_str.parse().map_err(AppError::Other)?;
                Ok(Some(Profile {
                    display_name: row.get(0),
                    bio: row.get(1),
                    avatar_hash: row.get(2),
                    avatar_ticket: row.get(3),
                    visibility,
                    updated_at: row.get::<i64, _>(6) as u64,
                    signature: row.get(5),
                }))
            }
            None => Ok(None),
        }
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
