//! Retention of downloaded media. A downloaded blob stays in the blob store forever, unless
//! the user chose a retention (`MIN_RETENTION_DAYS` days or more); then a cleanup removes
//! it once it is older. The cleanup runs once a day and when the user asks for it.
//!
//! iroh-blobs deletes blobs only through its garbage collection, which the store runs every
//! `TICK`. Before each sweep it asks the worker of this module which blobs to keep besides
//! the ones it marked (blobs in use, such as one being added). The worker answers with an
//! abort unless a cleanup is due or asked for; then it keeps the media of the user's own
//! posts, of bookmarked posts and of the messages the user sent, the user's avatar, and
//! every blob downloaded within the retention, and lets the sweep remove the rest.
//!
//! A blob marked for removal is removed by a cleanup that runs for the marks alone, within
//! `TICK`, whatever the retention, unless it is kept for one of those reasons. Marked are
//! the media that no stored post, message or profile names any more once posts are
//! deleted (by their author, or those of an unfollowed or blocked user, or of one whose
//! profile was only viewed), a conversation is deleted, an avatar is replaced or a blocked
//! user's avatar hidden, and the attachments the user removed or did not send.
//!
//! `fetch_blob_bytes` records a download before it starts, and a blob the user adds is
//! recorded as downloaded before it is added, so a sweep running meanwhile keeps the blob.
//! Blobs with no recorded download, such as those downloaded before the records existed,
//! are recorded as downloaded at the first cleanup that finds them.

use crate::error::{AppError, CmdResult};
use crate::state::SharedIdentity;
use crate::storage::Storage;
use futures_lite::StreamExt;
use iroh_blobs::Hash;
use iroh_blobs::api::blobs::BlobStatus;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::store::{GcConfig, ProtectCb, ProtectOutcome};
use protocol::{BlobHash, now_millis};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// The shortest retention, in days.
pub const MIN_RETENTION_DAYS: u32 = 7;
/// The time between automatic cleanups.
const AUTOMATIC_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// How often the store's garbage collection asks whether to sweep, so a cleanup the user
/// asks for runs within this time.
const TICK: Duration = Duration::from_secs(5);
/// How long a cleanup the user asked for waits for the garbage collection.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// What a cleanup removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MediaCleanupReport {
    /// Blobs removed.
    pub removed: u64,
    /// Their bytes.
    pub bytes: u64,
}

/// The blobs in the store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MediaUsage {
    pub files: u64,
    pub bytes: u64,
}

enum Request {
    /// The garbage collection is about to sweep: `marked` are the blobs it keeps, and the
    /// answer is every blob to keep, with whether to sweep at all.
    Sweep {
        marked: HashSet<Hash>,
        answer: oneshot::Sender<(HashSet<Hash>, ProtectOutcome)>,
    },
    /// The user asked for a cleanup.
    Clean(oneshot::Sender<CmdResult<MediaCleanupReport>>),
}

/// The handle of the worker, through which the user asks for a cleanup.
#[derive(Clone)]
pub struct MediaCleanup {
    requests: mpsc::UnboundedSender<Request>,
}

/// The worker's end, until the store it answers for is open.
pub(crate) struct PendingWorker {
    requests: mpsc::UnboundedReceiver<Request>,
}

impl MediaCleanup {
    /// A handle, the worker's end and the garbage collection configuration of the blob
    /// store, which asks the worker before each sweep.
    pub(crate) fn new() -> (Self, PendingWorker, GcConfig) {
        let (sender, requests) = mpsc::unbounded_channel();
        let gc_sender = sender.clone();
        // The callback's future must be `Sync`, so it only passes messages; the worker
        // reads the database and the store.
        let protect: ProtectCb = Arc::new(move |live: &mut HashSet<Hash>| {
            let sender = gc_sender.clone();
            Box::pin(async move {
                let (answer, answered) = oneshot::channel();
                let marked = std::mem::take(live);
                if sender.send(Request::Sweep { marked, answer }).is_err() {
                    return ProtectOutcome::Abort;
                }
                match answered.await {
                    Ok((keep, outcome)) => {
                        *live = keep;
                        outcome
                    }
                    Err(_) => ProtectOutcome::Abort,
                }
            })
        });
        let config = GcConfig {
            interval: TICK,
            add_protected: Some(protect),
        };
        (
            Self { requests: sender },
            PendingWorker { requests },
            config,
        )
    }

    /// Run a cleanup now and return what it removed.
    pub async fn clean(&self) -> CmdResult<MediaCleanupReport> {
        let (reply, report) = oneshot::channel();
        self.requests
            .send(Request::Clean(reply))
            .map_err(|_| "the media cleanup is not running")?;
        match tokio::time::timeout(REQUEST_TIMEOUT, report).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("the media cleanup stopped".into()),
            Err(_) => Err("the media cleanup did not run in time".into()),
        }
    }
}

impl PendingWorker {
    /// Answer the garbage collection of `store` until `shutdown` is cancelled.
    pub(crate) fn spawn(
        self,
        store: FsStore,
        storage: Arc<Storage>,
        identity: SharedIdentity,
        shutdown: CancellationToken,
    ) {
        tokio::spawn(run(self.requests, store, storage, identity, shutdown));
    }
}

/// The retention stored in `storage`, in days; `None`, also when none was chosen, keeps
/// downloads forever.
pub(crate) async fn retention_days(storage: &Storage) -> CmdResult<Option<u32>> {
    let value = storage
        .get_preference(crate::preferences::MEDIA_RETENTION_DAYS)
        .await?;
    Ok(match value.as_deref() {
        None | Some("0") => None,
        Some(days) => match days.parse::<u32>() {
            Ok(days) => Some(days.max(MIN_RETENTION_DAYS)),
            Err(_) => {
                log::warn!("[media] unreadable retention {days:?}; keeping media forever");
                None
            }
        },
    })
}

/// Store the retention: `days` (at least `MIN_RETENTION_DAYS`), or forever (`None`).
pub(crate) async fn set_retention_days(storage: &Storage, days: Option<u32>) -> CmdResult<()> {
    let value = match days {
        None => "0".to_string(),
        Some(days) if days < MIN_RETENTION_DAYS => {
            return Err(format!("media is kept for at least {MIN_RETENTION_DAYS} days").into());
        }
        Some(days) => days.to_string(),
    };
    storage
        .set_preference(crate::preferences::MEDIA_RETENTION_DAYS, &value)
        .await
}

/// The blobs in `store` and their bytes.
pub(crate) async fn usage(store: &FsStore) -> CmdResult<MediaUsage> {
    let mut usage = MediaUsage::default();
    for hash in store.blobs().list().hashes().await? {
        if hash == Hash::EMPTY {
            continue;
        }
        usage.files += 1;
        usage.bytes += stored_bytes(store, hash).await?;
    }
    Ok(usage)
}

async fn stored_bytes(store: &FsStore, hash: Hash) -> CmdResult<u64> {
    let status = store
        .blobs()
        .status(hash)
        .await
        .map_err(|e| AppError::Other(format!("blob store status request failed: {e}")))?;
    Ok(match status {
        BlobStatus::Complete { size } => size,
        BlobStatus::Partial { size } => size.unwrap_or(0),
        BlobStatus::NotFound => 0,
    })
}

async fn run(
    mut requests: mpsc::UnboundedReceiver<Request>,
    store: FsStore,
    storage: Arc<Storage>,
    identity: SharedIdentity,
    shutdown: CancellationToken,
) {
    let mut waiting: Vec<oneshot::Sender<CmdResult<MediaCleanupReport>>> = Vec::new();
    let mut last_run = match storage
        .get_preference(crate::preferences::MEDIA_CLEANUP_AT)
        .await
    {
        Ok(value) => value.and_then(|at| at.parse::<u64>().ok()),
        Err(e) => {
            log::warn!("[media] reading the time of the last cleanup: {e}");
            None
        }
    };
    loop {
        let request = tokio::select! {
            _ = shutdown.cancelled() => break,
            request = requests.recv() => match request {
                Some(request) => request,
                None => break,
            },
        };
        let (marked, answer) = match request {
            Request::Clean(reply) => {
                waiting.push(reply);
                continue;
            }
            Request::Sweep { marked, answer } => (marked, answer),
        };
        let now = now_millis();
        if waiting.is_empty()
            && !automatic_due(&storage, last_run, now).await
            && !removals_marked(&storage).await
        {
            let _ = answer.send((marked, ProtectOutcome::Abort));
            continue;
        }
        match plan(&store, &storage, &identity, marked, now).await {
            Ok((keep, report, cutoff, removal_marks)) => {
                let _ = answer.send((keep, ProtectOutcome::Continue));
                log::info!(
                    "[media] cleanup removes {} blobs ({} bytes)",
                    report.removed,
                    report.bytes
                );
                last_run = Some(now);
                if let Err(e) = storage
                    .set_preference(crate::preferences::MEDIA_CLEANUP_AT, &now.to_string())
                    .await
                {
                    log::warn!("[media] storing the time of the cleanup: {e}");
                }
                if let Some(cutoff) = cutoff
                    && let Err(e) = storage.forget_media_downloads_before(cutoff).await
                {
                    log::warn!("[media] forgetting expired downloads: {e}");
                }
                if let Err(e) = storage.forget_media_removals(&removal_marks).await {
                    log::warn!("[media] forgetting the removal marks: {e}");
                }
                for reply in waiting.drain(..) {
                    let _ = reply.send(Ok(report));
                }
            }
            Err(e) => {
                log::warn!("[media] cleanup failed: {e}");
                let _ = answer.send((HashSet::new(), ProtectOutcome::Abort));
                for reply in waiting.drain(..) {
                    let _ = reply.send(Err(e.to_string().into()));
                }
            }
        }
    }
}

/// Delete the tags that earlier versions gave every blob the user added, which kept the
/// blob forever, and mark for removal those of the blobs nothing stored names any more:
/// the media of deleted own posts, replaced avatars and attachments never sent. Blobs the
/// user adds are now kept as their own posts, sent messages and avatar name them
/// (`Storage::referenced_media`). Does nothing once no tag is left.
pub(crate) async fn untag_own_media(store: &FsStore, storage: &Storage) -> CmdResult<()> {
    let error = |e: &dyn std::fmt::Display| AppError::Other(format!("listing tags: {e}"));
    let mut tags = store.tags().list().await.map_err(|e| error(&e))?;
    let mut hashes = Vec::new();
    while let Some(tag) = tags.next().await {
        let tag = tag.map_err(|e| error(&e))?;
        hashes.push(BlobHash::from(*tag.hash.as_bytes()));
    }
    if hashes.is_empty() {
        return Ok(());
    }
    let marked = storage.mark_media_for_removal(&hashes).await?;
    let deleted = store.tags().delete_all().await?;
    log::info!("[media] deleted {deleted} tags of own media; {marked} blobs no longer used");
    Ok(())
}

/// Whether the automatic cleanup is due at `now`: downloads expire, and the last cleanup
/// ran `AUTOMATIC_INTERVAL` ago or never.
async fn automatic_due(storage: &Storage, last_run: Option<u64>, now: u64) -> bool {
    let due =
        last_run.is_none_or(|at| now.saturating_sub(at) >= AUTOMATIC_INTERVAL.as_millis() as u64);
    if !due {
        return false;
    }
    match retention_days(storage).await {
        Ok(retention) => retention.is_some(),
        Err(e) => {
            log::warn!("[media] reading the retention: {e}");
            false
        }
    }
}

/// Whether a blob is marked for removal, for which a cleanup runs at once.
async fn removals_marked(storage: &Storage) -> bool {
    match storage.has_media_to_remove().await {
        Ok(marked) => marked,
        Err(e) => {
            log::warn!("[media] reading the removal marks: {e}");
            false
        }
    }
}

/// The blobs to keep besides `marked`, what the sweep then removes, the time before
/// which downloads expired (`None`: none expire), and the removal marks it acted on.
async fn plan(
    store: &FsStore,
    storage: &Storage,
    identity: &SharedIdentity,
    marked: HashSet<Hash>,
    now: u64,
) -> CmdResult<(
    HashSet<Hash>,
    MediaCleanupReport,
    Option<u64>,
    Vec<BlobHash>,
)> {
    let to_hash = |hash: BlobHash| Hash::from_bytes(*hash.as_bytes());
    // The marks this cleanup acts on, read before anything is kept: the marks forgotten
    // after it (`forget_media_removals`) are only these.
    let removal_marks = storage.media_removal_marks().await?;
    let me = identity.read().await.master_pubkey.clone();
    let cutoff = retention_days(storage)
        .await?
        .map(|days| now.saturating_sub(u64::from(days) * DAY_MS));
    let mut keep = marked;
    keep.extend(
        storage
            .referenced_media(&me)
            .await?
            .into_iter()
            .map(to_hash),
    );

    let stored = store.blobs().list().hashes().await?;
    // The downloads not kept so far; those without a record are dated now, so they are
    // kept for the whole retention from the first cleanup that finds them.
    let downloads: Vec<BlobHash> = stored
        .iter()
        .filter(|hash| **hash != Hash::EMPTY && !keep.contains(*hash))
        .map(|hash| BlobHash::from(*hash.as_bytes()))
        .collect();
    storage.backfill_media_downloads(&downloads, now).await?;
    keep.extend(
        storage
            .media_downloaded_since(cutoff)
            .await?
            .into_iter()
            .map(to_hash),
    );

    let mut report = MediaCleanupReport::default();
    for hash in stored {
        if hash != Hash::EMPTY && !keep.contains(&hash) {
            report.removed += 1;
            report.bytes += stored_bytes(store, hash).await?;
        }
    }
    Ok((keep, report, cutoff, removal_marks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Identity;
    use iroh::SecretKey;
    use protocol::test_util::{id, pk};
    use protocol::{Id, Pubkey};

    const DAY: u64 = DAY_MS;

    struct Node {
        dir: std::path::PathBuf,
        store: FsStore,
        storage: Arc<Storage>,
        me: Pubkey,
        cleanup: MediaCleanup,
        shutdown: CancellationToken,
    }

    impl Drop for Node {
        fn drop(&mut self) {
            self.shutdown.cancel();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A blob store with the cleanup's garbage collection and a retention of 30 days, whose
    /// last cleanup ran just now, so that only a requested cleanup sweeps.
    async fn node() -> Node {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).unwrap();
        let dir = std::env::temp_dir().join(format!("proscenium-media-{}", hex::encode(random)));
        let storage = Arc::new(Storage::open_in_memory().await.unwrap());
        storage
            .set_preference(
                crate::preferences::MEDIA_CLEANUP_AT,
                &now_millis().to_string(),
            )
            .await
            .unwrap();
        set_retention_days(&storage, Some(30)).await.unwrap();
        let identity: SharedIdentity = Arc::new(tokio::sync::RwLock::new(Identity::new(
            SecretKey::from_bytes(&[1; 32]),
            SecretKey::from_bytes(&[2; 32]),
        )));
        let me = identity.read().await.master_pubkey.clone();
        let (cleanup, worker, gc) = MediaCleanup::new();
        let mut options = iroh_blobs::store::fs::options::Options::new(&dir);
        options.gc = Some(gc);
        let store = FsStore::load_with_opts(dir.join("blobs.db"), options)
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        worker.spawn(store.clone(), storage.clone(), identity, shutdown.clone());
        Node {
            dir,
            store,
            storage,
            me,
            cleanup,
            shutdown,
        }
    }

    impl Node {
        /// A blob with no tag, as a download leaves it, recorded as downloaded `age` ago;
        /// `None` records no download.
        async fn downloaded(&self, data: &str, age: Option<u64>) -> Hash {
            let tag = self.store.blobs().add_slice(data).temp_tag().await.unwrap();
            let hash = tag.hash();
            drop(tag);
            if let Some(age) = age {
                self.storage
                    .record_media_download(&blob_hash(hash), now_millis() - age)
                    .await
                    .unwrap();
            }
            hash
        }

        /// A message the user sent to `peer` with the blob `hash` attached.
        async fn sent_message(&self, message: &Id, peer: &Pubkey, hash: Hash) {
            let conversation_id = Storage::conversation_id(&self.me, peer);
            let message = self.message(message, &conversation_id, &self.me, peer, hash);
            self.storage
                .insert_outgoing_dm(&message, "", "{}", 0)
                .await
                .unwrap();
        }

        /// A message `peer` sent to the user with the blob `hash` attached.
        async fn received_message(&self, message: &Id, peer: &Pubkey, hash: Hash) {
            let conversation_id = Storage::conversation_id(&self.me, peer);
            let message = self.message(message, &conversation_id, peer, &self.me, hash);
            self.storage
                .import_synced_dm(peer, &message, true)
                .await
                .unwrap();
        }

        fn message(
            &self,
            id: &Id,
            conversation_id: &str,
            from: &Pubkey,
            to: &Pubkey,
            hash: Hash,
        ) -> protocol::StoredMessage {
            protocol::StoredMessage {
                id: id.clone(),
                conversation_id: conversation_id.to_string(),
                from_pubkey: from.clone(),
                to_pubkey: to.clone(),
                content: String::new(),
                timestamp: 1,
                media: vec![protocol::MediaAttachment {
                    hash: blob_hash(hash),
                    ticket: String::new(),
                    mime_type: "image/png".into(),
                    filename: "a.png".into(),
                    size: 1,
                    poster: None,
                }],
                read: true,
                delivered: true,
                reply_to: None,
            }
        }

        /// A post of `author` with the blob `hash` attached.
        async fn post(&self, post: &Id, author: &Pubkey, hash: Hash) {
            let media = format!(
                r#"[{{"hash":"{}","ticket":"","mime_type":"image/png","filename":"a.png","size":1}}]"#,
                blob_hash(hash)
            );
            sqlx::query(
                "INSERT INTO posts (id, author, content, timestamp, media_json)
                 VALUES (?1, ?2, '', 1, ?3)",
            )
            .bind(post)
            .bind(author)
            .bind(media)
            .execute(self.storage.pool())
            .await
            .unwrap();
        }

        /// A post of `author` with the video `video` attached, whose poster is `poster`.
        async fn video_post(&self, post: &Id, author: &Pubkey, video: Hash, poster: Hash) {
            let media = format!(
                r#"[{{"hash":"{}","ticket":"","mime_type":"video/webm","filename":"a.webm","size":1,"poster":{{"hash":"{}","ticket":"","size":1,"width":1,"height":1}}}}]"#,
                blob_hash(video),
                blob_hash(poster)
            );
            sqlx::query(
                "INSERT INTO posts (id, author, content, timestamp, media_json)
                 VALUES (?1, ?2, '', 1, ?3)",
            )
            .bind(post)
            .bind(author)
            .bind(media)
            .execute(self.storage.pool())
            .await
            .unwrap();
        }

        async fn bookmark(&self, post: &Id, state: &str) {
            sqlx::query("INSERT INTO bookmarks (post_id, created_at, state) VALUES (?1, 1, ?2)")
                .bind(post)
                .bind(state)
                .execute(self.storage.pool())
                .await
                .unwrap();
        }

        async fn has(&self, hash: Hash) -> bool {
            self.store.blobs().has(hash).await.unwrap()
        }

        /// Wait until the sweep that follows a cleanup removed `hashes`.
        async fn wait_removed(&self, hashes: &[Hash]) {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            loop {
                let mut left = false;
                for hash in hashes {
                    left |= self.has(*hash).await;
                }
                if !left {
                    return;
                }
                assert!(tokio::time::Instant::now() < deadline, "blobs not removed");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    fn blob_hash(hash: Hash) -> BlobHash {
        BlobHash::from(*hash.as_bytes())
    }

    #[tokio::test]
    async fn a_cleanup_removes_the_downloads_older_than_the_retention() {
        let node = node().await;
        let sent = node.downloaded("sent", Some(40 * DAY)).await;
        node.sent_message(&id("dm1"), &pk("friend"), sent).await;
        let received = node.downloaded("received", Some(40 * DAY)).await;
        node.received_message(&id("dm2"), &pk("friend"), received)
            .await;
        let expired = node.downloaded("expired", Some(40 * DAY)).await;
        let recent = node.downloaded("recent", Some(DAY)).await;
        let unrecorded = node.downloaded("unrecorded", None).await;
        let in_own_post = node.downloaded("in own post", Some(40 * DAY)).await;
        node.post(&id("own"), &node.me.clone(), in_own_post).await;
        let bookmarked = node.downloaded("bookmarked", Some(40 * DAY)).await;
        node.post(&id("marked"), &pk("other"), bookmarked).await;
        node.bookmark(&id("marked"), "active").await;
        let unbookmarked = node.downloaded("unbookmarked", Some(40 * DAY)).await;
        node.post(&id("unmarked"), &pk("other"), unbookmarked).await;
        node.bookmark(&id("unmarked"), "removed").await;
        let video = node.downloaded("video", Some(40 * DAY)).await;
        let poster = node.downloaded("poster", Some(40 * DAY)).await;
        node.video_post(&id("video"), &node.me.clone(), video, poster)
            .await;

        let report = node.cleanup.clean().await.unwrap();
        assert_eq!(
            report,
            MediaCleanupReport {
                removed: 3,
                bytes: ("received".len() + "expired".len() + "unbookmarked".len()) as u64,
            }
        );
        node.wait_removed(&[received, expired, unbookmarked]).await;
        for kept in [
            sent,
            recent,
            unrecorded,
            in_own_post,
            bookmarked,
            video,
            poster,
        ] {
            assert!(node.has(kept).await);
        }
        // The blob found without a record is dated by the cleanup, and the expired records
        // are forgotten.
        let recorded = node.storage.media_downloaded_since(None).await.unwrap();
        assert!(recorded.contains(&blob_hash(unrecorded)));
        assert!(!recorded.contains(&blob_hash(expired)));
        assert_eq!(
            usage(&node.store).await.unwrap().files,
            7,
            "the seven kept blobs"
        );
    }

    #[tokio::test]
    async fn the_media_of_deleted_own_posts_and_replaced_avatars_is_removed() {
        let node = node().await;
        // Downloads are kept forever, and no cleanup is asked for.
        set_retention_days(&node.storage, None).await.unwrap();
        let me = node.me.clone();
        let posted = node.downloaded("posted", Some(0)).await;
        node.post(&id("mine"), &me, posted).await;
        let also_sent = node.downloaded("also sent", Some(0)).await;
        node.post(&id("mine2"), &me, also_sent).await;
        node.sent_message(&id("dm1"), &pk("friend"), also_sent)
            .await;
        let avatar = node.downloaded("avatar", Some(0)).await;
        let mut profile = protocol::Profile {
            display_name: "Me".into(),
            bio: String::new(),
            avatar_hash: Some(blob_hash(avatar)),
            avatar_ticket: None,
            visibility: protocol::Visibility::Public,
            signature: protocol::test_util::sig(),
            updated_at: 1,
        };
        node.storage.save_profile(&me, &profile).await.unwrap();

        let signature = protocol::test_util::sig();
        for post in [id("mine"), id("mine2")] {
            assert!(
                node.storage
                    .delete_post(&me, &post, &signature)
                    .await
                    .unwrap()
            );
        }
        profile.avatar_hash = None;
        profile.updated_at = 2;
        node.storage.save_profile(&me, &profile).await.unwrap();
        node.wait_removed(&[posted, avatar]).await;
        // The sent message still names its attachment.
        assert!(node.has(also_sent).await);
    }

    #[tokio::test]
    async fn tags_of_earlier_versions_are_deleted_and_unused_own_media_removed() {
        let node = node().await;
        set_retention_days(&node.storage, None).await.unwrap();
        let tagged = |data: &'static [u8]| {
            let store = node.store.clone();
            async move { store.add_bytes(data.to_vec()).await.unwrap().hash }
        };
        let posted = tagged(b"posted").await;
        node.post(&id("mine"), &node.me.clone(), posted).await;
        let unused = tagged(b"never sent").await;

        untag_own_media(&node.store, &node.storage).await.unwrap();
        let mut tags = node.store.tags().list().await.unwrap();
        assert!(tags.next().await.is_none(), "no tag is left");
        node.wait_removed(&[unused]).await;
        assert!(node.has(posted).await);
        // Once no tag is left, nothing is done.
        untag_own_media(&node.store, &node.storage).await.unwrap();
        assert!(!node.storage.has_media_to_remove().await.unwrap());
    }

    #[tokio::test]
    async fn downloads_kept_forever_are_not_removed() {
        let node = node().await;
        set_retention_days(&node.storage, None).await.unwrap();
        let old = node.downloaded("old", Some(4000 * DAY)).await;
        let report = node.cleanup.clean().await.unwrap();
        assert_eq!(report, MediaCleanupReport::default());
        assert!(node.has(old).await);
    }

    #[tokio::test]
    async fn the_media_of_an_authors_deleted_posts_is_removed_without_a_request() {
        let node = node().await;
        // Downloads are kept forever, and no cleanup is asked for.
        set_retention_days(&node.storage, None).await.unwrap();
        // The author is not blocked: an unfollow deletes posts this way too.
        let (blocked, other) = (pk("blocked"), pk("other"));
        let theirs = node.downloaded("theirs", Some(DAY)).await;
        node.post(&id("p1"), &blocked, theirs).await;
        let video = node.downloaded("their video", Some(DAY)).await;
        let poster = node.downloaded("their poster", None).await;
        node.video_post(&id("p2"), &blocked, video, poster).await;
        // A blob that a post of another author names too, one in a bookmarked post of
        // the author, and one that the user also posted.
        let shared = node.downloaded("shared", Some(DAY)).await;
        node.post(&id("p3"), &blocked, shared).await;
        node.post(&id("o1"), &other, shared).await;
        let bookmarked = node.downloaded("bookmarked", Some(DAY)).await;
        node.post(&id("p4"), &blocked, bookmarked).await;
        node.bookmark(&id("p4"), "active").await;
        let reposted = node.downloaded("posted by me too", Some(DAY)).await;
        node.post(&id("p5"), &blocked, reposted).await;
        node.post(&id("m1"), &node.me.clone(), reposted).await;
        let unrelated = node.downloaded("unrelated", Some(DAY)).await;
        node.post(&id("o2"), &other, unrelated).await;

        assert_eq!(
            node.storage.delete_posts_by_author(&blocked).await.unwrap(),
            5
        );
        assert!(node.storage.has_media_to_remove().await.unwrap());
        // A bookmark keeps no media once its post is gone.
        node.wait_removed(&[theirs, video, poster, bookmarked])
            .await;
        for kept in [shared, reposted, unrelated] {
            assert!(node.has(kept).await);
        }
        assert!(!node.storage.has_media_to_remove().await.unwrap());
        let authors: Vec<Pubkey> =
            sqlx::query_scalar("SELECT DISTINCT author FROM posts ORDER BY author")
                .fetch_all(node.storage.pool())
                .await
                .unwrap();
        let mut expected = vec![node.me.clone(), other];
        expected.sort_by_key(|author| author.to_string());
        assert_eq!(authors, expected);

        // Nothing is marked when the author has no posts left.
        assert_eq!(
            node.storage.delete_posts_by_author(&blocked).await.unwrap(),
            0
        );
        assert!(!node.storage.has_media_to_remove().await.unwrap());
    }

    #[tokio::test]
    async fn a_blocked_users_content_is_deleted_with_their_avatar() {
        let node = node().await;
        set_retention_days(&node.storage, None).await.unwrap();
        let (blocked, twin, other) = (pk("blocked"), pk("twin"), pk("other"));
        let profile = async |pubkey: &Pubkey, avatar: Hash| {
            sqlx::query("INSERT INTO profiles (pubkey, display_name, bio, avatar_hash) VALUES (?1, '', '', ?2)")
                .bind(pubkey)
                .bind(blob_hash(avatar))
                .execute(node.storage.pool())
                .await
                .unwrap();
        };
        let interaction = async |author: &Pubkey, target: &Id| {
            sqlx::query(
                "INSERT INTO interactions (id, author, kind, target_post_id, target_author, timestamp)
                 VALUES (?1, ?2, 'like', ?3, ?4, 1)",
            )
            .bind(id("like"))
            .bind(author)
            .bind(target)
            .bind(&node.me)
            .execute(node.storage.pool())
            .await
            .unwrap();
        };
        let interactions = async || -> Vec<Pubkey> {
            sqlx::query_scalar("SELECT author FROM interactions ORDER BY author")
                .fetch_all(node.storage.pool())
                .await
                .unwrap()
        };

        let avatar = node.downloaded("their avatar", Some(DAY)).await;
        profile(&blocked, avatar).await;
        let in_post = node.downloaded("in their post", Some(DAY)).await;
        node.post(&id("p1"), &blocked, in_post).await;
        interaction(&blocked, &id("mine")).await;
        interaction(&other, &id("mine")).await;
        let others_avatar = node.downloaded("another avatar", Some(DAY)).await;
        profile(&other, others_avatar).await;
        node.storage.block_user(&blocked).await.unwrap();

        assert_eq!(
            node.storage
                .delete_blocked_user_content(&blocked)
                .await
                .unwrap(),
            1
        );
        node.wait_removed(&[avatar, in_post]).await;
        assert!(node.has(others_avatar).await);
        assert_eq!(interactions().await, std::slice::from_ref(&other));

        // An avatar that another user's profile names too is kept.
        let common = node.downloaded("a common avatar", Some(DAY)).await;
        let gone = node.downloaded("gone", Some(DAY)).await;
        sqlx::query("UPDATE profiles SET avatar_hash=?2 WHERE pubkey=?1")
            .bind(&blocked)
            .bind(blob_hash(common))
            .execute(node.storage.pool())
            .await
            .unwrap();
        profile(&twin, common).await;
        node.post(&id("p2"), &blocked, gone).await;
        node.storage
            .delete_blocked_user_content(&blocked)
            .await
            .unwrap();
        node.wait_removed(&[gone]).await;
        assert!(node.has(common).await);
    }

    #[tokio::test]
    async fn the_retention_is_at_least_a_week() {
        let storage = Storage::open_in_memory().await.unwrap();
        // Kept forever until a retention is chosen.
        assert_eq!(retention_days(&storage).await.unwrap(), None);
        assert!(set_retention_days(&storage, Some(6)).await.is_err());
        set_retention_days(&storage, Some(7)).await.unwrap();
        assert_eq!(retention_days(&storage).await.unwrap(), Some(7));
        set_retention_days(&storage, None).await.unwrap();
        assert_eq!(retention_days(&storage).await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_automatic_cleanup_runs_daily_unless_downloads_are_kept_forever() {
        let storage = Storage::open_in_memory().await.unwrap();
        let now = 100 * DAY;
        // Nothing expires until a retention is chosen.
        assert!(!automatic_due(&storage, None, now).await);
        set_retention_days(&storage, Some(7)).await.unwrap();
        assert!(automatic_due(&storage, None, now).await);
        assert!(!automatic_due(&storage, Some(now - DAY / 2), now).await);
        assert!(automatic_due(&storage, Some(now - DAY), now).await);
        set_retention_days(&storage, None).await.unwrap();
        assert!(!automatic_due(&storage, None, now).await);
    }
}
