use crate::constants::MAX_REMOTE_LIST_ENTRIES;
use crate::error::AppError;
use protocol::{Pubkey, SocialGraphEntry, Visibility, now_millis};

use super::Storage;

/// Age after which a cached remote list is deleted when another list is stored.
const REMOTE_LIST_RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Which list of a remote user a cached row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteListKind {
    Follows,
    Followers,
}

impl RemoteListKind {
    fn as_str(self) -> &'static str {
        match self {
            RemoteListKind::Follows => "follows",
            RemoteListKind::Followers => "followers",
        }
    }
}

/// Cached remote social graph result.
pub struct CachedRemoteSocial {
    pub entries: Vec<SocialGraphEntry>,
    pub hidden: bool,
    pub fetched_at: Option<u64>,
}

/// Follower rows past which `record_gossip_follower` records a new follower only in place
/// of another.
pub(crate) const MAX_GOSSIP_FOLLOWERS: i64 = 10_000;

impl Storage {
    /// Visibility stored in the profile row of `pubkey`.
    ///
    /// A missing row means `Public`. A stored value that does not parse is an error,
    /// so a caller cannot treat a damaged row as `Public`.
    pub async fn get_visibility(&self, pubkey: &Pubkey) -> Result<Visibility, AppError> {
        let result: Option<String> =
            sqlx::query_scalar("SELECT visibility FROM profiles WHERE pubkey=?1")
                .bind(pubkey)
                .fetch_optional(&self.pool)
                .await?;
        match result {
            None => Ok(Visibility::Public),
            Some(value) => value
                .parse()
                .map_err(|e: String| AppError::Other(format!("stored visibility is invalid: {e}"))),
        }
    }

    // ---- Follows (rows with follower = the local user) ----
    //
    // A change sets `last_changed_at` above the stored value, so device sync keeps it even
    // if the stored value came from a device whose clock is ahead (`stored_timestamp`).

    pub async fn follow(&self, me: &Pubkey, entry: &SocialGraphEntry) -> Result<(), AppError> {
        let now = now_millis() as i64;
        sqlx::query(
            "INSERT INTO social_graph (follower, followee, followed_at, state, last_changed_at)
             VALUES (?1, ?2, ?3, 'active', ?4)
             ON CONFLICT(follower, followee) DO UPDATE SET followed_at=?3, state='active',
                last_changed_at=MAX(?4, social_graph.last_changed_at + 1)",
        )
        .bind(me)
        .bind(&entry.pubkey)
        .bind(entry.followed_at as i64)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark the follow of `pubkey` as removed. Returns `true` if an active follow existed.
    pub async fn unfollow(&self, me: &Pubkey, pubkey: &Pubkey) -> Result<bool, AppError> {
        let now = now_millis() as i64;
        let result = sqlx::query(
            "UPDATE social_graph SET state='removed', last_changed_at=MAX(?3, last_changed_at + 1)
             WHERE follower=?1 AND followee=?2 AND state='active' AND followed_at IS NOT NULL",
        )
        .bind(me)
        .bind(pubkey)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn get_follows(&self, me: &Pubkey) -> Result<Vec<SocialGraphEntry>, AppError> {
        let rows: Vec<(Pubkey, i64)> = sqlx::query_as(
            "SELECT followee, followed_at FROM social_graph
             WHERE follower=?1 AND state='active' AND followed_at IS NOT NULL
             ORDER BY followed_at DESC, followee ASC",
        )
        .bind(me)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(pubkey, followed_at)| SocialGraphEntry {
                pubkey,
                followed_at: followed_at as u64,
                first_seen: 0,
                last_seen: 0,
                is_online: false,
            })
            .collect())
    }

    pub async fn is_following(&self, me: &Pubkey, pubkey: &Pubkey) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM social_graph
             WHERE follower=?1 AND followee=?2 AND state='active' AND followed_at IS NOT NULL",
        )
        .bind(me)
        .bind(pubkey)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    // ---- Why a followed user's posts do not arrive (`access`) ----

    /// The stored access state of `pubkey`, if `me` follows them.
    pub async fn get_follow_access(
        &self,
        me: &Pubkey,
        pubkey: &Pubkey,
    ) -> Result<Option<String>, AppError> {
        let access = sqlx::query_scalar(
            "SELECT access FROM follow_access
             WHERE pubkey=?2 AND EXISTS (
                 SELECT 1 FROM social_graph
                 WHERE follower=?1 AND followee=?2 AND state='active'
                   AND followed_at IS NOT NULL)",
        )
        .bind(me)
        .bind(pubkey)
        .fetch_optional(&self.pool)
        .await?;
        Ok(access)
    }

    /// Store the access state of `pubkey`, or remove it with `None`. Returns whether the
    /// stored state changed.
    pub async fn set_follow_access(
        &self,
        pubkey: &Pubkey,
        access: Option<&str>,
    ) -> Result<bool, AppError> {
        let result = match access {
            Some(access) => {
                sqlx::query(
                    "INSERT INTO follow_access (pubkey, access) VALUES (?1, ?2)
                     ON CONFLICT(pubkey) DO UPDATE SET access=excluded.access
                     WHERE access != excluded.access",
                )
                .bind(pubkey)
                .bind(access)
                .execute(&self.pool)
                .await?
            }
            None => {
                sqlx::query("DELETE FROM follow_access WHERE pubkey=?1")
                    .bind(pubkey)
                    .execute(&self.pool)
                    .await?
            }
        };
        Ok(result.rows_affected() > 0)
    }

    /// Remove the access states of users `me` does not follow: follows also end where
    /// the state is not removed with them, as when another device of the user unfollows.
    pub async fn delete_follow_access_of_unfollowed(&self, me: &Pubkey) -> Result<(), AppError> {
        sqlx::query(
            "DELETE FROM follow_access WHERE pubkey NOT IN (
                 SELECT followee FROM social_graph
                 WHERE follower=?1 AND state='active' AND followed_at IS NOT NULL)",
        )
        .bind(me)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ---- Followers (rows with followee = the local user) ----

    /// True if `pubkey` is recorded as a follower of `me`.
    ///
    /// This is presence information for display and for push delivery. It does not grant
    /// access: Listed and Private checks use `is_approved_follower` and `is_mutual`.
    #[cfg(test)]
    pub async fn is_follower(&self, me: &Pubkey, pubkey: &Pubkey) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM social_graph
             WHERE follower=?1 AND followee=?2 AND first_seen IS NOT NULL",
        )
        .bind(pubkey)
        .bind(me)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Record `pubkey` as an online follower of `me`. The caller has verified the
    /// follower's identity. Returns `true` if no follower row existed before.
    pub async fn upsert_follower(
        &self,
        me: &Pubkey,
        pubkey: &Pubkey,
        now: u64,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let is_new = Self::upsert_follower_tx(&mut tx, me, pubkey, now, true).await?;
        tx.commit().await?;
        Ok(is_new)
    }

    /// Record `pubkey`, a neighbor on the own feed topic whose identity verified, as an
    /// online follower of `me`, as `upsert_follower` does. Anyone can join the topic of a
    /// Public user, so at `MAX_GOSSIP_FOLLOWERS` follower rows a new follower takes the
    /// place of the offline follower seen longest ago whom `me` neither approved nor
    /// follows, whose identity is then deleted if nothing else refers to it; with no such
    /// follower it is not recorded. Returns `None` if not recorded, else whether no
    /// follower row existed before.
    pub async fn record_gossip_follower(
        &self,
        me: &Pubkey,
        pubkey: &Pubkey,
        now: u64,
    ) -> Result<Option<bool>, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let (known, followers): (bool, i64) = sqlx::query_as(
            "SELECT
                EXISTS(SELECT 1 FROM social_graph
                    WHERE follower=?1 AND followee=?2 AND first_seen IS NOT NULL),
                (SELECT COUNT(*) FROM social_graph WHERE followee=?2 AND first_seen IS NOT NULL)",
        )
        .bind(pubkey)
        .bind(me)
        .fetch_one(&mut *tx)
        .await?;
        if !known && followers >= MAX_GOSSIP_FOLLOWERS {
            let evicted: Option<Pubkey> = sqlx::query_scalar(
                "SELECT s.follower FROM social_graph s
                 WHERE s.followee=?1 AND s.first_seen IS NOT NULL AND s.is_online=0
                   AND NOT EXISTS (SELECT 1 FROM follow_requests r
                       WHERE r.pubkey=s.follower AND r.status='approved')
                   AND NOT EXISTS (SELECT 1 FROM social_graph f
                       WHERE f.follower=?1 AND f.followee=s.follower AND f.state='active')
                 ORDER BY s.last_seen ASC, s.follower ASC LIMIT 1",
            )
            .bind(me)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(evicted) = evicted else {
                return Ok(None);
            };
            Self::delete_follower_tx(&mut tx, me, &evicted).await?;
            super::peer_identities::delete_unreferenced_identities_tx(&mut tx, &[evicted]).await?;
        }
        let is_new = Self::upsert_follower_tx(&mut tx, me, pubkey, now, true).await?;
        tx.commit().await?;
        Ok(Some(is_new))
    }

    /// Delete the row that records `pubkey` as a follower of `me`.
    pub(super) async fn delete_follower_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        me: &Pubkey,
        pubkey: &Pubkey,
    ) -> Result<(), AppError> {
        sqlx::query("DELETE FROM social_graph WHERE follower=?1 AND followee=?2")
            .bind(pubkey)
            .bind(me)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// Record `pubkey` as a follower of `me` inside an open write transaction. With
    /// `online`, the follower is marked online and seen at `now`: it is a neighbor on the
    /// own feed topic. Without, as when a follow request is approved, a new row is
    /// offline and an existing row keeps its online state and `last_seen`: an approval
    /// says nothing about whether a device of the follower is connected. Returns `true`
    /// if no follower row existed before.
    pub(super) async fn upsert_follower_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        me: &Pubkey,
        pubkey: &Pubkey,
        now: u64,
        online: bool,
    ) -> Result<bool, AppError> {
        let existing: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM social_graph
             WHERE follower=?1 AND followee=?2 AND first_seen IS NOT NULL",
        )
        .bind(pubkey)
        .bind(me)
        .fetch_one(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO social_graph (follower, followee, first_seen, last_seen, is_online)
             VALUES (?1, ?2, ?3, ?3, ?4)
             ON CONFLICT(follower, followee) DO UPDATE SET
                first_seen = COALESCE(first_seen, ?3),
                last_seen = CASE WHEN ?4 THEN ?3 ELSE COALESCE(last_seen, ?3) END,
                is_online = CASE WHEN ?4 THEN 1 ELSE is_online END",
        )
        .bind(pubkey)
        .bind(me)
        .bind(now as i64)
        .bind(online)
        .execute(&mut **tx)
        .await?;
        Ok(!existing)
    }

    /// Mark the recorded follower `pubkey` of `me` online, seen at `now`. Returns `None`
    /// if `pubkey` is not recorded as a follower, else whether it was offline before.
    pub async fn set_follower_online(
        &self,
        me: &Pubkey,
        pubkey: &Pubkey,
        now: u64,
    ) -> Result<Option<bool>, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let was_online: Option<bool> = sqlx::query_scalar(
            "SELECT is_online != 0 FROM social_graph
             WHERE follower=?1 AND followee=?2 AND first_seen IS NOT NULL",
        )
        .bind(pubkey)
        .bind(me)
        .fetch_optional(&mut *tx)
        .await?;
        if was_online.is_some() {
            sqlx::query(
                "UPDATE social_graph SET is_online=1, last_seen=?3
                 WHERE follower=?1 AND followee=?2",
            )
            .bind(pubkey)
            .bind(me)
            .bind(now as i64)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(was_online.map(|online| !online))
    }

    /// Mark the follower `pubkey` of `me` offline. Returns whether it was online.
    pub async fn set_follower_offline(
        &self,
        me: &Pubkey,
        pubkey: &Pubkey,
    ) -> Result<bool, AppError> {
        let result = sqlx::query(
            "UPDATE social_graph SET is_online=0
             WHERE follower=?1 AND followee=?2 AND is_online=1",
        )
        .bind(pubkey)
        .bind(me)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Mark every follower of `me` offline, as when the own feed topic is opened, closed
    /// or its neighbor events were missed. Returns the followers that were online.
    pub async fn set_followers_offline(&self, me: &Pubkey) -> Result<Vec<Pubkey>, AppError> {
        Ok(sqlx::query_scalar(
            "UPDATE social_graph SET is_online=0
             WHERE followee=?1 AND is_online=1 RETURNING follower",
        )
        .bind(me)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_followers(&self, me: &Pubkey) -> Result<Vec<SocialGraphEntry>, AppError> {
        let rows: Vec<(Pubkey, i64, i64, i32)> = sqlx::query_as(
            "SELECT follower, first_seen, last_seen, is_online FROM social_graph
             WHERE followee=?1 AND first_seen IS NOT NULL
             ORDER BY last_seen DESC, follower ASC",
        )
        .bind(me)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(pubkey, first_seen, last_seen, is_online)| SocialGraphEntry {
                    pubkey,
                    followed_at: 0,
                    first_seen: first_seen as u64,
                    last_seen: last_seen as u64,
                    is_online: is_online != 0,
                },
            )
            .collect())
    }

    pub async fn is_mutual(&self, me: &Pubkey, pubkey: &Pubkey) -> Result<bool, AppError> {
        Ok(self.is_following(me, pubkey).await? && self.is_approved_follower(pubkey).await?)
    }

    /// Master pubkeys that receive the local user's content by direct push.
    ///
    /// Listed: every approved follower. Private: approved followers that `me` follows.
    /// Public: none (content is sent on the gossip topic). Blocked users are excluded.
    pub async fn get_push_recipients(
        &self,
        me: &Pubkey,
        visibility: Visibility,
    ) -> Result<Vec<Pubkey>, AppError> {
        let sql = match visibility {
            Visibility::Public => return Ok(Vec::new()),
            Visibility::Listed => {
                "SELECT fr.pubkey FROM follow_requests fr
                 WHERE fr.status='approved' AND fr.pubkey != ?1
                   AND fr.pubkey NOT IN
                       (SELECT pubkey FROM moderation WHERE kind='block' AND state='active')
                 ORDER BY fr.pubkey"
            }
            Visibility::Private => {
                "SELECT fr.pubkey FROM follow_requests fr
                 WHERE fr.status='approved' AND fr.pubkey != ?1
                   AND fr.pubkey NOT IN
                       (SELECT pubkey FROM moderation WHERE kind='block' AND state='active')
                   AND fr.pubkey IN
                       (SELECT followee FROM social_graph
                        WHERE follower=?1 AND state='active' AND followed_at IS NOT NULL)
                 ORDER BY fr.pubkey"
            }
        };
        let recipients: Vec<Pubkey> = sqlx::query_scalar(sql)
            .bind(me)
            .fetch_all(&self.pool)
            .await?;
        Ok(recipients)
    }

    // ---- Lists fetched from other users (table remote_social_graph) ----

    /// Replace the cached list `kind` of `remote_pubkey` with `entries`.
    ///
    /// Entries whose pubkey is not a canonical key are skipped and at most
    /// `MAX_REMOTE_LIST_ENTRIES` are stored. Nothing is written to `social_graph`.
    pub async fn cache_remote_list(
        &self,
        remote_pubkey: &Pubkey,
        kind: RemoteListKind,
        entries: &[SocialGraphEntry],
        hidden: bool,
    ) -> Result<(), AppError> {
        let now = now_millis();
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        sqlx::query("DELETE FROM remote_social_graph WHERE owner = ?1 AND kind = ?2")
            .bind(remote_pubkey)
            .bind(kind.as_str())
            .execute(&mut *tx)
            .await?;

        for entry in entries.iter().take(MAX_REMOTE_LIST_ENTRIES) {
            sqlx::query(
                "INSERT OR IGNORE INTO remote_social_graph
                    (owner, kind, pubkey, followed_at, first_seen, last_seen)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .bind(remote_pubkey)
            .bind(kind.as_str())
            .bind(&entry.pubkey)
            .bind(entry.followed_at.min(i64::MAX as u64) as i64)
            .bind(entry.first_seen.min(i64::MAX as u64) as i64)
            .bind(entry.last_seen.min(i64::MAX as u64) as i64)
            .execute(&mut *tx)
            .await?;
        }

        let meta_sql = match kind {
            RemoteListKind::Follows => {
                "INSERT INTO remote_social_meta (pubkey, follows_hidden, follows_fetched_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(pubkey) DO UPDATE SET follows_hidden = ?2, follows_fetched_at = ?3"
            }
            RemoteListKind::Followers => {
                "INSERT INTO remote_social_meta (pubkey, followers_hidden, followers_fetched_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(pubkey) DO UPDATE SET followers_hidden = ?2, followers_fetched_at = ?3"
            }
        };
        sqlx::query(meta_sql)
            .bind(remote_pubkey)
            .bind(hidden)
            .bind(now as i64)
            .execute(&mut *tx)
            .await?;

        // Delete lists of users whose two lists were both fetched before the cutoff.
        let cutoff = now.saturating_sub(REMOTE_LIST_RETENTION_MS) as i64;
        sqlx::query(
            "DELETE FROM remote_social_graph WHERE owner IN
                (SELECT pubkey FROM remote_social_meta
                 WHERE COALESCE(follows_fetched_at, 0) < ?1
                   AND COALESCE(followers_fetched_at, 0) < ?1)",
        )
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM remote_social_meta
             WHERE COALESCE(follows_fetched_at, 0) < ?1
               AND COALESCE(followers_fetched_at, 0) < ?1",
        )
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    /// The cached list `kind` of `remote_pubkey`, or `None` if it was never fetched.
    pub async fn get_cached_remote_list(
        &self,
        remote_pubkey: &Pubkey,
        kind: RemoteListKind,
    ) -> Result<Option<CachedRemoteSocial>, AppError> {
        let meta_sql = match kind {
            RemoteListKind::Follows => {
                "SELECT follows_hidden, follows_fetched_at FROM remote_social_meta WHERE pubkey = ?1"
            }
            RemoteListKind::Followers => {
                "SELECT followers_hidden, followers_fetched_at FROM remote_social_meta WHERE pubkey = ?1"
            }
        };
        let meta: Option<(bool, Option<i64>)> = sqlx::query_as(meta_sql)
            .bind(remote_pubkey)
            .fetch_optional(&self.pool)
            .await?;

        let Some((hidden, Some(fetched_at))) = meta else {
            return Ok(None);
        };

        let order = match kind {
            RemoteListKind::Follows => {
                "SELECT pubkey, followed_at, first_seen, last_seen FROM remote_social_graph
                 WHERE owner = ?1 AND kind = ?2 ORDER BY followed_at DESC, pubkey ASC"
            }
            RemoteListKind::Followers => {
                "SELECT pubkey, followed_at, first_seen, last_seen FROM remote_social_graph
                 WHERE owner = ?1 AND kind = ?2 ORDER BY last_seen DESC, pubkey ASC"
            }
        };
        let rows: Vec<(Pubkey, i64, i64, i64)> = sqlx::query_as(order)
            .bind(remote_pubkey)
            .bind(kind.as_str())
            .fetch_all(&self.pool)
            .await?;

        Ok(Some(CachedRemoteSocial {
            entries: rows
                .into_iter()
                .map(
                    |(pubkey, followed_at, first_seen, last_seen)| SocialGraphEntry {
                        pubkey,
                        followed_at: followed_at as u64,
                        first_seen: first_seen as u64,
                        last_seen: last_seen as u64,
                        is_online: false,
                    },
                )
                .collect(),
            hidden,
            fetched_at: Some(fetched_at as u64),
        }))
    }
}
