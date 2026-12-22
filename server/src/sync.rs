//! Requester side of the peer sync protocol (`PeerRequest::Sync` on the peer ALPN).

use crate::ingestion::{IngestionManager, is_public};
use crate::storage::{ChangeError, RegistrationChange};
use iroh::endpoint::Connection;
use protocol::{
    Id, Interaction, MAX_FRAME_SIZE, MAX_SYNC_IDS, MAX_SYNC_TOMBSTONES, PEER_ALPN, PeerRequest,
    Post, PostTombstone, Pubkey, SyncFrame, SyncMode, SyncRequest, SyncSummary, now_millis,
    post_ids_digest, read_frame, sends_only_newer_interactions, short_id, validate_profile,
    verify_delete_post_signature, verify_interaction_signature, verify_linked_devices_announcement,
    verify_post_signature, verify_profile_signature,
};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{Instant, timeout};

/// Time allowed to connect to one NodeId.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// NodeIds of one user dialed per sync before the sync fails.
const MAX_DIAL_ATTEMPTS: usize = 3;
/// Time allowed to send the request and receive the summary.
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(15);
/// Time allowed to open the data stream and send the id list.
const ID_LIST_TIMEOUT: Duration = Duration::from_secs(30);
/// Time allowed to receive one frame.
const FRAME_TIMEOUT: Duration = Duration::from_secs(30);
/// Time allowed for one sync from connect to the last frame. A sync that exceeds it
/// counts as failed.
const SYNC_TOTAL_TIMEOUT: Duration = Duration::from_secs(300);
/// Time the frames of one sync may take before `MIN_SYNC_BYTES_PER_SEC` applies.
const SYNC_PROGRESS_GRACE: Duration = Duration::from_secs(30);
/// Lowest average rate of frame bytes after `SYNC_PROGRESS_GRACE`. A responder that
/// sends slower fails the sync, so it does not hold a sync permit for
/// `SYNC_TOTAL_TIMEOUT` by sending small frames slowly.
const MIN_SYNC_BYTES_PER_SEC: u64 = 16 * 1024;
const MAX_SUMMARY_BYTES: usize = 64 * 1024;
/// Data frames accepted in one sync.
const MAX_SYNC_FRAMES: usize = 2_000;
/// Frames without an item accepted in one sync. Without this limit a responder holds the
/// sync permit for `SYNC_TOTAL_TIMEOUT` by sending one empty frame per `FRAME_TIMEOUT`.
const MAX_EMPTY_FRAMES: usize = 16;

/// Items checked between two yields to the scheduler. One signature verification takes
/// tens of microseconds and one frame can hold tens of thousands of items.
const VERIFY_CHUNK: usize = 64;

/// Wait before the next sync of a user after its first failed sync; it doubles with each
/// further failure, up to `SYNC_RETRY_MAX`. Zero in tests, which sync again at once.
#[cfg(not(test))]
const SYNC_RETRY_BASE: Duration = Duration::from_secs(5 * 60);
#[cfg(test)]
const SYNC_RETRY_BASE: Duration = Duration::ZERO;
const SYNC_RETRY_MAX: Duration = Duration::from_secs(6 * 60 * 60);

/// How a sync of one user ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncOutcome {
    Completed,
    /// The sync failed or exceeded `SYNC_TOTAL_TIMEOUT`.
    Failed,
}

/// Outcomes of the recent syncs of one user, kept in memory.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SyncHealth {
    /// Syncs that failed since the last completed one.
    failures: u32,
    /// Earliest start of the next sync after a failure.
    retry_at: Option<Instant>,
    /// End of the last completed sync.
    completed_at: Option<Instant>,
}

impl SyncHealth {
    /// Apply the outcome of a sync that ended at `now`. A failure delays the next sync
    /// by `retry_base` doubled per earlier failure, at most `SYNC_RETRY_MAX`.
    pub(crate) fn record(&mut self, outcome: SyncOutcome, now: Instant, retry_base: Duration) {
        if outcome == SyncOutcome::Completed {
            self.failures = 0;
            self.retry_at = None;
            self.completed_at = Some(now);
            return;
        }
        self.failures = self.failures.saturating_add(1);
        let doublings = self.failures.saturating_sub(1).min(16);
        let delay = retry_base
            .saturating_mul(1 << doublings)
            .min(SYNC_RETRY_MAX);
        self.retry_at = Some(now + delay);
    }

    /// Whether a sync may start at `now`.
    pub(crate) fn is_due(&self, now: Instant) -> bool {
        self.retry_at.is_none_or(|at| now >= at)
    }

    /// Whether a sync completed less than `age` before `now`.
    pub(crate) fn completed_within(&self, age: Duration, now: Instant) -> bool {
        self.completed_at
            .is_some_and(|at| now.saturating_duration_since(at) < age)
    }
}

/// Keep the items for which `is_valid` returns true. Yields to the scheduler after every
/// `VERIFY_CHUNK` items, so the checks of one frame do not occupy a worker thread
/// without interruption.
async fn retain_valid<T>(items: Vec<T>, is_valid: impl Fn(&T) -> bool) -> Vec<T> {
    let mut valid = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 && index % VERIFY_CHUNK == 0 {
            tokio::task::yield_now().await;
        }
        if is_valid(&item) {
            valid.push(item);
        }
    }
    valid
}

/// Counts of one sync.
#[derive(Debug, Default)]
pub struct SyncStats {
    /// Posts inserted.
    pub posts: usize,
    /// Interactions inserted.
    pub interactions: usize,
    /// Stored posts deleted because of a received tombstone.
    pub deleted_posts: u64,
    /// Stored interactions deleted because the author's complete interaction set lacks
    /// them.
    pub deleted_interactions: u64,
    /// Items not stored: wrong author, failed validation or signature, or over a limit.
    pub rejected: usize,
    received_posts: usize,
    received_interactions: usize,
    received_tombstones: usize,
}

/// The time by which the frames of a sync whose frame phase started at `started` must
/// have delivered more than `received_bytes`: `SYNC_PROGRESS_GRACE`, plus one second per
/// `MIN_SYNC_BYTES_PER_SEC` bytes received.
pub(crate) fn progress_deadline(started: Instant, received_bytes: u64) -> Instant {
    let earned = Duration::from_secs_f64(received_bytes as f64 / MIN_SYNC_BYTES_PER_SEC as f64);
    started + SYNC_PROGRESS_GRACE + earned.min(SYNC_TOTAL_TIMEOUT)
}

/// Interactions accepted in one sync for a limit of `max_per_user` stored per user: a
/// complete interaction set holds the stored ones and those made since, which can at
/// most double it.
fn max_sync_interactions(max_per_user: u32) -> usize {
    (max_per_user as usize).saturating_mul(2)
}

/// Entry in `IngestionManager::syncing`; removed when dropped.
struct SyncSlot<'a> {
    syncing: &'a Mutex<HashSet<Pubkey>>,
    pubkey: &'a Pubkey,
}

impl<'a> SyncSlot<'a> {
    /// `None` if a sync of `pubkey` is already queued or running.
    fn acquire(syncing: &'a Mutex<HashSet<Pubkey>>, pubkey: &'a Pubkey) -> Option<Self> {
        let inserted = syncing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pubkey.clone());
        inserted.then_some(Self { syncing, pubkey })
    }
}

impl Drop for SyncSlot<'_> {
    fn drop(&mut self) {
        self.syncing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.pubkey);
    }
}

impl IngestionManager {
    /// The recorded `SyncHealth` of `pubkey`; the default if none is recorded.
    pub(crate) fn sync_health(&self, pubkey: &Pubkey) -> SyncHealth {
        self.sync_health
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pubkey)
            .copied()
            .unwrap_or_default()
    }

    fn record_sync_outcome(&self, pubkey: &Pubkey, outcome: SyncOutcome) {
        self.sync_health
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(pubkey.clone())
            .or_default()
            .record(outcome, Instant::now(), SYNC_RETRY_BASE);
    }

    /// Sync `pubkey` from one of its devices and log the result. Returns without
    /// syncing if a sync of `pubkey` is already queued or running, or if its last sync
    /// failed and the retry delay of `SyncHealth::record` has not passed. Waits for a
    /// permit of `sync_permits`, then records the outcome.
    pub(crate) async fn sync_user(self: &Arc<Self>, pubkey: &Pubkey) {
        let Some(_slot) = SyncSlot::acquire(&self.syncing, pubkey) else {
            return;
        };
        if !self.sync_health(pubkey).is_due(Instant::now()) {
            return;
        }
        // The semaphore is never closed.
        let Ok(_permit) = self.sync_permits.acquire().await else {
            return;
        };

        let mut stats = SyncStats::default();
        let result = timeout(SYNC_TOTAL_TIMEOUT, self.sync_from_peer(pubkey, &mut stats)).await;
        let outcome = match &result {
            Ok(Ok(())) => SyncOutcome::Completed,
            Ok(Err(_)) | Err(_) => SyncOutcome::Failed,
        };
        self.record_sync_outcome(pubkey, outcome);
        if outcome == SyncOutcome::Completed
            && let Err(e) = self
                .storage
                .record_sync_completed(pubkey, i64::try_from(now_millis()).unwrap_or(i64::MAX))
                .await
        {
            tracing::error!(
                "[sync] failed to record the sync of {}: {e}",
                short_id(pubkey)
            );
        }
        if stats.posts > 0
            || stats.interactions > 0
            || stats.deleted_posts > 0
            || stats.deleted_interactions > 0
        {
            tracing::info!(
                "[sync] {}: stored {} posts and {} interactions, deleted {} posts and {} interactions",
                short_id(pubkey),
                stats.posts,
                stats.interactions,
                stats.deleted_posts,
                stats.deleted_interactions
            );
        }
        if stats.rejected > 0 {
            tracing::warn!(
                "[sync] {}: {} received items were not stored",
                short_id(pubkey),
                stats.rejected
            );
        }
        match result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("[sync] sync of {} failed: {e}", short_id(pubkey)),
            Err(_) => tracing::warn!(
                "[sync] sync of {} exceeded {}s",
                short_id(pubkey),
                SYNC_TOTAL_TIMEOUT.as_secs()
            ),
        }
    }

    /// Connect to the first reachable stored NodeId of `pubkey`, at most
    /// `MAX_DIAL_ATTEMPTS` of them, each with `CONNECT_TIMEOUT`.
    async fn connect_to_user(&self, pubkey: &Pubkey) -> anyhow::Result<Connection> {
        let mut last_error = anyhow::anyhow!("no NodeId stored");
        for node_id in self
            .stored_node_ids(pubkey)
            .await
            .into_iter()
            .take(MAX_DIAL_ATTEMPTS)
        {
            match timeout(CONNECT_TIMEOUT, self.endpoint.connect(node_id, PEER_ALPN)).await {
                Ok(Ok(conn)) => return Ok(conn),
                Ok(Err(e)) => {
                    last_error = anyhow::anyhow!("connect to {} failed: {e}", node_id.fmt_short());
                }
                Err(_) => {
                    last_error = anyhow::anyhow!(
                        "connect to {} exceeded {}s",
                        node_id.fmt_short(),
                        CONNECT_TIMEOUT.as_secs()
                    );
                }
            }
        }
        Err(last_error)
    }

    async fn sync_from_peer(
        self: &Arc<Self>,
        pubkey: &Pubkey,
        stats: &mut SyncStats,
    ) -> anyhow::Result<()> {
        let conn = self.connect_to_user(pubkey).await?;
        let result = self.sync_over_connection(&conn, pubkey, stats).await;
        // The responder waits for this close before it ends its handler.
        conn.close(0u32.into(), b"done");
        result
    }

    async fn sync_over_connection(
        self: &Arc<Self>,
        conn: &Connection,
        pubkey: &Pubkey,
        stats: &mut SyncStats,
    ) -> anyhow::Result<()> {
        let cursor = self
            .storage
            .get_sync_cursor(pubkey, self.min_timestamp(), self.limits.max_posts_per_user)
            .await?;
        let mut sorted_ids = cursor.post_ids.clone();
        let request = PeerRequest::Sync(SyncRequest {
            author: pubkey.clone(),
            post_count: cursor.post_ids.len() as u64,
            interaction_count: cursor.interaction_count,
            newest_timestamp: cursor.newest_post_timestamp,
            newest_interaction_timestamp: cursor.newest_interaction_timestamp,
            post_ids_digest: post_ids_digest(&mut sorted_ids),
            tombstone_count: cursor.tombstone_count,
            since: cursor.since,
            announcement: None,
        });
        let request_bytes = protocol::to_wire(&request)?;

        // First stream: request out, summary in.
        let summary: SyncSummary = timeout(SUMMARY_TIMEOUT, async {
            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(&request_bytes).await?;
            send.finish()?;
            let bytes = recv.read_to_end(MAX_SUMMARY_BYTES).await?;
            anyhow::Ok(protocol::from_wire::<SyncSummary>(&bytes)?)
        })
        .await
        .map_err(|_| anyhow::anyhow!("no summary within {}s", SUMMARY_TIMEOUT.as_secs()))??;

        // The signed device list replaces the stored device NodeIds if its version is higher.
        if let Some(announcement) = &summary.announcement {
            if announcement.master_pubkey != pubkey {
                tracing::warn!(
                    "[sync] {}: device announcement names another user",
                    short_id(pubkey)
                );
            } else if let Err(reason) = verify_linked_devices_announcement(announcement) {
                tracing::warn!(
                    "[sync] {}: invalid device announcement: {reason}",
                    short_id(pubkey)
                );
            } else {
                match self.storage.cache_announcement(announcement).await {
                    Ok(_) => {}
                    Err(ChangeError::Rejected(rejection)) => tracing::warn!(
                        "[sync] {}: device announcement not stored: {rejection}",
                        short_id(pubkey)
                    ),
                    Err(ChangeError::Storage(e)) => return Err(e),
                }
            }
        }

        if let Some(profile) = &summary.profile {
            let verified =
                validate_profile(profile).and_then(|()| verify_profile_signature(profile, pubkey));
            match verified {
                Ok(()) => {
                    let change = RegistrationChange::PeerProfile {
                        master_pubkey: pubkey,
                        profile,
                    };
                    match self.apply_registration_change(change).await {
                        // The profile ended the public registration; nothing is fetched.
                        Ok(outcome) if !is_public(&outcome) => return Ok(()),
                        Ok(_) => {}
                        Err(ChangeError::Rejected(rejection)) => {
                            anyhow::bail!("profile not applied: {rejection}")
                        }
                        Err(ChangeError::Storage(e)) => return Err(e),
                    }
                }
                Err(reason) => tracing::warn!(
                    "[sync] {}: invalid profile in summary: {reason}",
                    short_id(pubkey)
                ),
            }
        }

        if summary.mode == SyncMode::UpToDate {
            return Ok(());
        }

        // Second stream: the id list for `NeedIdDiff` (the newest `MAX_SYNC_IDS` ids),
        // nothing for `TimestampCatchUp`. The responder's `accept_bi` returns only after
        // data or the finish of the stream was sent.
        let known_ids: Vec<&Id> = cursor.post_ids.iter().take(MAX_SYNC_IDS).collect();
        let id_list = match summary.mode {
            SyncMode::NeedIdDiff => Some(protocol::to_wire(&known_ids)?),
            _ => None,
        };
        let mut recv = timeout(ID_LIST_TIMEOUT, async {
            let (mut send, recv) = conn.open_bi().await?;
            if let Some(id_list) = &id_list {
                send.write_all(id_list).await?;
            }
            send.finish()?;
            anyhow::Ok(recv)
        })
        .await
        .map_err(|_| anyhow::anyhow!("id list not sent within {}s", ID_LIST_TIMEOUT.as_secs()))??;

        // The responder sends every interaction of the author, not only newer ones, when
        // the count difference is not explained by interactions after the newest stored
        // timestamp. The ids of that set identify the interactions the author deleted.
        let full_interaction_set = summary.server_interaction_count != cursor.interaction_count
            && !sends_only_newer_interactions(
                summary.server_interaction_count,
                cursor.interaction_count,
                summary.interactions_after_count,
            );
        let mut received_interaction_ids: Vec<Id> = Vec::new();

        let (mut frames, mut empty_frames) = (0usize, 0usize);
        let started = Instant::now();
        let mut received_bytes = 0u64;
        loop {
            let progress_until = progress_deadline(started, received_bytes);
            let frame_until = (Instant::now() + FRAME_TIMEOUT).min(progress_until);
            let frame = tokio::time::timeout_at(frame_until, read_frame(&mut recv, MAX_FRAME_SIZE))
                .await
                .map_err(|_| {
                    if frame_until == progress_until {
                        anyhow::anyhow!(
                            "peer sent less than {} KiB/s",
                            MIN_SYNC_BYTES_PER_SEC / 1024
                        )
                    } else {
                        anyhow::anyhow!("no frame within {}s", FRAME_TIMEOUT.as_secs())
                    }
                })??;
            let Some(frame) = frame else {
                break;
            };
            received_bytes = received_bytes.saturating_add(frame.len() as u64);
            let frame = protocol::from_wire::<SyncFrame>(&frame)?;
            frames += 1;
            let items = match &frame {
                SyncFrame::Tombstones(items) => items.len(),
                SyncFrame::Posts(items) => items.len(),
                SyncFrame::Interactions(items) => items.len(),
            };
            if items == 0 {
                empty_frames += 1;
            }
            if frames > MAX_SYNC_FRAMES || empty_frames > MAX_EMPTY_FRAMES {
                anyhow::bail!(
                    "peer sent more than {MAX_SYNC_FRAMES} frames or {MAX_EMPTY_FRAMES} empty frames"
                );
            }
            match frame {
                SyncFrame::Tombstones(tombstones) => {
                    self.store_synced_tombstones(pubkey, tombstones, stats)
                        .await?;
                }
                SyncFrame::Posts(posts) => {
                    self.store_synced_posts(pubkey, posts, stats).await?;
                }
                SyncFrame::Interactions(interactions) => {
                    if full_interaction_set {
                        received_interaction_ids.extend(interactions.iter().map(|i| i.id.clone()));
                    }
                    self.store_synced_interactions(pubkey, interactions, stats)
                        .await?;
                }
            }
        }

        // The stream ended with its end marker and carried the responding device's
        // complete set of the requested window.
        if full_interaction_set
            && received_interaction_ids.len() as u64 == summary.server_interaction_count
        {
            stats.deleted_interactions = self
                .storage
                .delete_interactions_not_in(pubkey, cursor.since, &received_interaction_ids)
                .await?;
        }
        Ok(())
    }

    /// Verify the tombstones of one frame; delete the named posts and store the
    /// tombstones. Fails once more than `MAX_SYNC_TOMBSTONES` were received in the sync.
    async fn store_synced_tombstones(
        &self,
        pubkey: &Pubkey,
        tombstones: Vec<PostTombstone>,
        stats: &mut SyncStats,
    ) -> anyhow::Result<()> {
        stats.received_tombstones = stats.received_tombstones.saturating_add(tombstones.len());
        if stats.received_tombstones > MAX_SYNC_TOMBSTONES {
            anyhow::bail!("peer sent more than {MAX_SYNC_TOMBSTONES} tombstones");
        }
        let received = tombstones.len();
        let verified = retain_valid(tombstones, |t| {
            t.author == pubkey
                && verify_delete_post_signature(&t.id, &t.author, &t.signature).is_ok()
        })
        .await;
        stats.rejected += received - verified.len();
        let ids: Vec<Id> = verified.into_iter().map(|t| t.id).collect();
        stats.deleted_posts += self.storage.apply_tombstones(pubkey, &ids).await?;
        Ok(())
    }

    /// Verify the posts of one frame and insert them. Fails once more than
    /// `max_posts_per_user` posts were received in the sync.
    async fn store_synced_posts(
        &self,
        pubkey: &Pubkey,
        posts: Vec<Post>,
        stats: &mut SyncStats,
    ) -> anyhow::Result<()> {
        let max_posts = self.limits.max_posts_per_user;
        stats.received_posts = stats.received_posts.saturating_add(posts.len());
        if stats.received_posts > max_posts as usize {
            anyhow::bail!("peer sent more than {max_posts} posts");
        }
        let received = posts.len();
        let verified = retain_valid(posts, |post| {
            self.check_post_fields(post, pubkey).is_ok() && verify_post_signature(post).is_ok()
        })
        .await;
        stats.rejected += received - verified.len();
        let count = self
            .storage
            .insert_posts(pubkey, &verified, max_posts)
            .await?;
        stats.posts += count.stored;
        stats.rejected += count.over_limit;
        Ok(())
    }

    /// Verify the interactions of one frame and insert them. Fails once more than
    /// `max_sync_interactions` interactions were received in the sync.
    async fn store_synced_interactions(
        &self,
        pubkey: &Pubkey,
        interactions: Vec<Interaction>,
        stats: &mut SyncStats,
    ) -> anyhow::Result<()> {
        let max = max_sync_interactions(self.limits.max_interactions_per_user);
        stats.received_interactions = stats
            .received_interactions
            .saturating_add(interactions.len());
        if stats.received_interactions > max {
            anyhow::bail!("peer sent more than {max} interactions");
        }
        let received = interactions.len();
        let verified = retain_valid(interactions, |interaction| {
            self.check_interaction_fields(interaction, pubkey).is_ok()
                && verify_interaction_signature(interaction).is_ok()
        })
        .await;
        stats.rejected += received - verified.len();
        let count = self.storage.insert_interactions(pubkey, &verified).await?;
        stats.interactions += count.stored;
        stats.rejected += count.over_limit;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: Duration = Duration::from_secs(300);

    #[test]
    fn failures_delay_the_next_sync_and_a_completed_sync_clears_the_delay() {
        let t0 = Instant::now();
        let mut health = SyncHealth::default();
        assert!(health.is_due(t0));

        health.record(SyncOutcome::Failed, t0, BASE);
        assert!(!health.is_due(t0 + BASE - Duration::from_secs(1)));
        assert!(health.is_due(t0 + BASE));
        health.record(SyncOutcome::Failed, t0 + BASE, BASE);
        assert!(!health.is_due(t0 + BASE * 3 - Duration::from_secs(1)));
        assert!(health.is_due(t0 + BASE * 3), "the delay doubled");
        for _ in 0..40 {
            health.record(SyncOutcome::Failed, t0, BASE);
        }
        assert!(
            health.is_due(t0 + SYNC_RETRY_MAX),
            "the delay is at most the maximum"
        );

        health.record(SyncOutcome::Completed, t0, BASE);
        assert!(health.is_due(t0));
    }

    #[test]
    fn the_age_of_the_last_completed_sync_is_kept() {
        let t0 = Instant::now();
        let hour = Duration::from_secs(3600);
        let mut health = SyncHealth::default();
        assert!(!health.completed_within(hour, t0));
        health.record(SyncOutcome::Completed, t0, BASE);
        assert!(health.completed_within(hour, t0 + hour - Duration::from_secs(1)));
        assert!(!health.completed_within(hour, t0 + hour));
        assert!(!health.completed_within(Duration::ZERO, t0));
        // A failure later does not change when the last sync completed.
        health.record(SyncOutcome::Failed, t0 + BASE, BASE);
        assert!(health.completed_within(hour, t0 + BASE));
    }

    #[test]
    fn a_sync_must_keep_a_minimum_rate_after_the_grace_period() {
        let t0 = Instant::now();
        assert_eq!(progress_deadline(t0, 0), t0 + SYNC_PROGRESS_GRACE);
        // Each `MIN_SYNC_BYTES_PER_SEC` bytes earn one second.
        assert_eq!(
            progress_deadline(t0, 10 * MIN_SYNC_BYTES_PER_SEC),
            t0 + SYNC_PROGRESS_GRACE + Duration::from_secs(10)
        );
        // One small frame per `FRAME_TIMEOUT` falls behind within the grace period plus
        // a few frames.
        let mut received = 0;
        let mut now = t0;
        let mut frames = 0;
        while now < progress_deadline(t0, received) {
            now += FRAME_TIMEOUT - Duration::from_secs(1);
            received += 1024;
            frames += 1;
        }
        assert!(frames <= 2, "a slow responder sent {frames} frames");
        assert!(progress_deadline(t0, u64::MAX) <= t0 + SYNC_PROGRESS_GRACE + SYNC_TOTAL_TIMEOUT);
    }

    #[test]
    fn a_sync_may_send_up_to_twice_the_interaction_limit() {
        assert_eq!(max_sync_interactions(50_000), 100_000);
        assert_eq!(max_sync_interactions(u32::MAX), 2 * u32::MAX as usize);
    }

    #[test]
    fn a_second_sync_of_a_user_is_skipped_while_one_is_queued_or_running() {
        let syncing = Mutex::new(HashSet::new());
        let pubkey = crate::test_util::TestUser::new(1).master_pubkey;
        let slot = SyncSlot::acquire(&syncing, &pubkey);
        assert!(slot.is_some());
        assert!(SyncSlot::acquire(&syncing, &pubkey).is_none());
        drop(slot);
        assert!(SyncSlot::acquire(&syncing, &pubkey).is_some());
    }
}
