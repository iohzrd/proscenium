//! The media of stored posts and the avatars of registered users, for the web pages.
//!
//! A worker fetches each named blob from the devices of a user who names it, into the
//! file `<data_dir>/media/<hash>`. The blob protocol verifies every chunk against the
//! hash. The file's content type is read from its first bytes, never from what the post
//! says, and only pictures, videos and sounds are kept. Blobs that nothing names any
//! more lose their row and their file.

use crate::config::MediaConfig;
use crate::storage::{MediaJob, Storage};
use iroh::Endpoint;
use iroh::endpoint::Connection;
use iroh_blobs::Hash;
use iroh_blobs::get::request::{get_blob, get_verified_size};
use iroh_blobs::ticket::BlobTicket;
use protocol::{BlobHash, MAX_BLOB_TICKET_LEN, Pubkey, now_millis, short_id};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// Time between two rounds of the worker.
const ROUND_INTERVAL: Duration = Duration::from_secs(20);
/// Most blobs taken up in one round.
const ROUND_JOBS: i64 = 100;
/// Users whose devices are asked at the same time. A file is held in memory while it
/// arrives, so this also bounds the memory of the fetches.
const CONCURRENT_OWNERS: usize = 2;
/// Devices of one user asked for a blob.
const MAX_DEVICES_TRIED: usize = 3;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SIZE_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Wait after the first failed attempt; doubled per further one, up to `MAX_RETRY_DELAY`.
const RETRY_DELAY: Duration = Duration::from_secs(5 * 60);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(6 * 60 * 60);
/// Wait before a blob is tried again that did not fit into the space left.
const FULL_RETRY_DELAY: Duration = Duration::from_secs(60 * 60);
const MIB: u64 = 1024 * 1024;

/// The content type of a file that starts with `bytes`, if it is a picture, a video or a
/// sound that browsers show. HTML, SVG, scripts and documents have none, so they are
/// never served.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    let at = |offset: usize, magic: &[u8]| bytes.get(offset..offset + magic.len()) == Some(magic);
    if at(0, &[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if at(0, b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if at(0, b"GIF87a") || at(0, b"GIF89a") {
        return Some("image/gif");
    }
    if at(0, b"RIFF") {
        return if at(8, b"WEBP") {
            Some("image/webp")
        } else if at(8, b"WAVE") {
            Some("audio/wav")
        } else {
            None
        };
    }
    if at(4, b"ftyp") {
        // ISO base media: the brand tells pictures and sound from video.
        return match bytes.get(8..12)? {
            b"avif" | b"avis" => Some("image/avif"),
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => None,
            b"M4A " | b"M4B " => Some("audio/mp4"),
            _ => Some("video/mp4"),
        };
    }
    if at(0, &[0x1a, 0x45, 0xdf, 0xa3]) {
        return Some("video/webm");
    }
    if at(0, b"OggS") {
        return Some("audio/ogg");
    }
    if at(0, b"fLaC") {
        return Some("audio/flac");
    }
    if at(0, b"ID3") {
        return Some("audio/mpeg");
    }
    // An MPEG audio frame: eleven sync bits, then a version that is not reserved and a
    // layer; the third byte holds a bitrate and a sample rate that exist. Layer bits 00
    // are an AAC stream (ADTS), whose sync has twelve bits and whose third byte holds a
    // sample rate that exists.
    match bytes {
        [0xff, second, third, ..] if second & 0xe0 == 0xe0 && second & 0x18 != 0x08 => {
            match second & 0x06 {
                0x00 if second & 0xf0 == 0xf0 && (third >> 2) & 0x0f < 13 => Some("audio/aac"),
                0x00 => None,
                _ if third & 0xf0 != 0xf0 && third & 0x0c != 0x0c => Some("audio/mpeg"),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The files of the fetched media: `<data_dir>/media/<hash>`.
#[derive(Debug, Clone)]
pub struct MediaFiles {
    dir: PathBuf,
}

impl MediaFiles {
    /// The media directory of `data_dir`, created if it is missing.
    pub fn open(data_dir: &Path) -> std::io::Result<Self> {
        let dir = data_dir.join("media");
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    /// The media directory of `data_dir` if it exists. Unlike `open` it creates nothing,
    /// so an operator command run as another user than the server's leaves no directory
    /// behind that the server cannot write to.
    pub fn existing(data_dir: &Path) -> Option<Self> {
        let dir = data_dir.join("media");
        dir.is_dir().then_some(Self { dir })
    }

    pub fn path(&self, hash: &BlobHash) -> PathBuf {
        self.dir.join(hash.to_string())
    }

    /// Write the file of `hash`: to a temporary file first, so that the file exists only
    /// whole.
    pub(crate) async fn write(&self, hash: &BlobHash, bytes: &[u8]) -> std::io::Result<()> {
        let temporary = self.dir.join(format!("{hash}.tmp"));
        tokio::fs::write(&temporary, bytes).await?;
        tokio::fs::rename(&temporary, self.path(hash)).await
    }

    async fn remove(&self, hash: &BlobHash) {
        match tokio::fs::remove_file(self.path(hash)).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("[media] deleting the file of {hash} failed: {e}"),
        }
    }

    /// Delete every file of the directory that is not the file of one of `kept`: what an
    /// interrupted write or removal left. Returns how many.
    async fn remove_all_but(&self, kept: &HashSet<String>) -> std::io::Result<u64> {
        let mut removed = 0;
        let mut entries = tokio::fs::read_dir(&self.dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            if !kept.contains(name.to_string_lossy().as_ref()) && entry.file_type().await?.is_file()
            {
                tokio::fs::remove_file(entry.path()).await?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Delete the rows and the files of the media that no stored post and no profile of an
/// active registration names any more. Returns how many files were deleted.
pub async fn remove_unreferenced(storage: &Storage, files: &MediaFiles) -> anyhow::Result<u64> {
    let mut removed = 0;
    for (hash, stored) in storage.take_unreferenced_media().await? {
        if stored {
            files.remove(&hash).await;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Why a blob was not fetched.
#[derive(Debug)]
enum FetchError {
    /// No device of the user could be reached.
    Unreachable,
    /// The blob has this many bytes, more than `max_file_mb`.
    TooLarge(u64),
    /// The blob's proven size is more than the room left for its owner or in all.
    NoRoom,
    /// The devices reached did not send it.
    Failed(String),
}

/// The devices of one user, connected to as they are needed.
struct Devices<'a> {
    endpoint: Endpoint,
    quota: &'a Quota,
    owner: &'a Pubkey,
    node_ids: Vec<Pubkey>,
    /// The connection to each device tried; `None` if it could not be reached.
    connections: HashMap<Pubkey, Option<Connection>>,
}

impl Devices<'_> {
    async fn connection(&mut self, node_id: &Pubkey) -> Option<Connection> {
        if let Some(known) = self.connections.get(node_id) {
            return known.clone();
        }
        let connecting = self
            .endpoint
            .connect(iroh::PublicKey::from(node_id), iroh_blobs::ALPN);
        let connection = match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
            Ok(Ok(connection)) => Some(connection),
            Ok(Err(e)) => {
                tracing::debug!("[media] connect to {} failed: {e}", short_id(node_id));
                None
            }
            Err(_) => None,
        };
        self.connections.insert(node_id.clone(), connection.clone());
        connection
    }

    /// The blob `hash` of at most `max_size` bytes, from the first device that sends it:
    /// `preferred` first, if it is a device of the user. Its proven size is reserved in
    /// `quota` before its content is requested; the reservation is returned with it.
    async fn fetch(
        &mut self,
        hash: &BlobHash,
        preferred: Option<&Pubkey>,
        max_size: u64,
    ) -> Result<(Vec<u8>, Reservation), FetchError> {
        let mut order: Vec<Pubkey> = self.node_ids.clone();
        if let Some(position) = preferred.and_then(|p| order.iter().position(|id| id == p)) {
            order[..=position].rotate_right(1);
        }
        let mut error = FetchError::Unreachable;
        for node_id in order.iter().take(MAX_DEVICES_TRIED) {
            let Some(connection) = self.connection(node_id).await else {
                continue;
            };
            match fetch_from(connection, hash, max_size, self.quota, self.owner).await {
                Ok(fetched) => return Ok(fetched),
                // The size is proven for the hash: every device has the same blob.
                Err(e @ (FetchError::TooLarge(_) | FetchError::NoRoom)) => return Err(e),
                Err(e) => error = e,
            }
        }
        Err(error)
    }
}

/// Ask the device at `connection` for the blob `hash`. The device first proves the size,
/// so a blob above `max_size`, or one for which `quota` has no room left for `owner`, is
/// refused before its content is requested; then every chunk received is verified against
/// the hash.
async fn fetch_from(
    connection: Connection,
    hash: &BlobHash,
    max_size: u64,
    quota: &Quota,
    owner: &Pubkey,
) -> Result<(Vec<u8>, Reservation), FetchError> {
    let hash = Hash::from_bytes(*hash.as_bytes());
    let failed = |what: &str| FetchError::Failed(what.to_string());
    let (size, _) =
        tokio::time::timeout(SIZE_REQUEST_TIMEOUT, get_verified_size(&connection, &hash))
            .await
            .map_err(|_| failed("the size request timed out"))?
            .map_err(|e| FetchError::Failed(e.to_string()))?;
    if size > max_size {
        return Err(FetchError::TooLarge(size));
    }
    let reservation = quota
        .reserve(owner, size)
        .await
        .map_err(|e| FetchError::Failed(format!("reading the media sizes failed: {e}")))?
        .ok_or(FetchError::NoRoom)?;
    let bytes = tokio::time::timeout(TRANSFER_TIMEOUT, get_blob(connection, hash).bytes())
        .await
        .map_err(|_| failed("the transfer timed out"))?
        .map_err(|e| FetchError::Failed(e.to_string()))?;
    if bytes.len() as u64 != size {
        return Err(failed(
            "the device sent another amount of data than the blob's size",
        ));
    }
    Ok((bytes.into(), reservation))
}

/// Media bytes on the way, reserved before a fetch so that fetches for several owners at
/// the same time cannot together exceed `max_user_mb` or `max_total_mb`.
#[derive(Debug, Default)]
struct Reserved {
    total: u64,
    by_owner: HashMap<Pubkey, u64>,
}

/// The room left for media: `max_user_mb` and `max_total_mb` less the stored media and
/// the reservations of fetches in progress.
pub(crate) struct Quota {
    storage: Arc<Storage>,
    max_user: u64,
    max_total: u64,
    reserved: Arc<std::sync::Mutex<Reserved>>,
    /// Held while the room is computed and a reservation is made, so two reservations
    /// cannot both take the same room.
    reserving: tokio::sync::Mutex<()>,
}

impl Quota {
    pub(crate) fn new(storage: Arc<Storage>, max_user: u64, max_total: u64) -> Self {
        Self {
            storage,
            max_user,
            max_total,
            reserved: Arc::default(),
            reserving: tokio::sync::Mutex::new(()),
        }
    }

    /// The bytes left for `owner`: of `max_user` and of `max_total`, the less.
    ///
    /// The reservations are read before the stored sizes. A reservation is released only
    /// after its bytes are stored (`Reservation`), so bytes released in between are in
    /// the stored sizes; bytes counted twice only make the room smaller.
    pub(crate) async fn room(&self, owner: &Pubkey) -> anyhow::Result<u64> {
        let (reserved_total, reserved_of_owner) = {
            let reserved = self.reserved.lock().unwrap_or_else(|e| e.into_inner());
            let of_owner = reserved.by_owner.get(owner).copied().unwrap_or(0);
            (reserved.total, of_owner)
        };
        let total = self.storage.media_bytes().await?;
        let of_owner = self.storage.media_bytes_of(owner).await?;
        let room_total = self
            .max_total
            .saturating_sub(total.saturating_add(reserved_total));
        let room_of_owner = self
            .max_user
            .saturating_sub(of_owner.saturating_add(reserved_of_owner));
        Ok(room_total.min(room_of_owner))
    }

    /// Reserve `size` bytes for `owner` if they fit into the room left. `None` if not.
    pub(crate) async fn reserve(
        &self,
        owner: &Pubkey,
        size: u64,
    ) -> anyhow::Result<Option<Reservation>> {
        let _reserving = self.reserving.lock().await;
        if size > self.room(owner).await? {
            return Ok(None);
        }
        let mut reserved = self.reserved.lock().unwrap_or_else(|e| e.into_inner());
        reserved.total = reserved.total.saturating_add(size);
        let of_owner = reserved.by_owner.entry(owner.clone()).or_default();
        *of_owner = of_owner.saturating_add(size);
        Ok(Some(Reservation {
            reserved: self.reserved.clone(),
            owner: owner.clone(),
            size,
        }))
    }
}

/// Bytes reserved in a `Quota`, released when dropped: after the blob's row records its
/// size, or once the blob is not kept.
pub(crate) struct Reservation {
    reserved: Arc<std::sync::Mutex<Reserved>>,
    owner: Pubkey,
    size: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut reserved = self.reserved.lock().unwrap_or_else(|e| e.into_inner());
        reserved.total = reserved.total.saturating_sub(self.size);
        if let Some(of_owner) = reserved.by_owner.get_mut(&self.owner) {
            *of_owner = of_owner.saturating_sub(self.size);
            if *of_owner == 0 {
                reserved.by_owner.remove(&self.owner);
            }
        }
    }
}

/// The wait before attempt number `attempts + 1` of a blob.
fn retry_delay(attempts: i64) -> Duration {
    let doublings = u32::try_from(attempts.clamp(0, 16)).unwrap_or(16);
    RETRY_DELAY
        .saturating_mul(1u32 << doublings)
        .min(MAX_RETRY_DELAY)
}

fn millis_from_now(delay: Duration) -> i64 {
    let at = now_millis().saturating_add(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX));
    i64::try_from(at).unwrap_or(i64::MAX)
}

/// Fetches the named media and removes what nothing names any more.
pub struct MediaWorker {
    endpoint: Endpoint,
    storage: Arc<Storage>,
    files: MediaFiles,
    max_file: u64,
    quota: Quota,
}

impl MediaWorker {
    pub fn new(
        endpoint: Endpoint,
        storage: Arc<Storage>,
        files: MediaFiles,
        config: &MediaConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            endpoint,
            quota: Quota::new(
                storage.clone(),
                config.max_user_mb.saturating_mul(MIB),
                config.max_total_mb.saturating_mul(MIB),
            ),
            storage,
            files,
            max_file: config.max_file_mb.saturating_mul(MIB),
        })
    }

    /// Run rounds for as long as the process runs.
    pub fn start(self: &Arc<Self>) {
        let worker = self.clone();
        tokio::spawn(async move {
            if let Err(e) = worker.remove_stray_files().await {
                tracing::error!("[media] cleaning the media directory failed: {e}");
            }
            loop {
                if let Err(e) = worker.round().await {
                    tracing::error!("[media] round failed: {e}");
                }
                tokio::time::sleep(ROUND_INTERVAL).await;
            }
        });
    }

    /// Delete the files without a stored row: temporary files and files whose row was
    /// removed while the process was not running.
    pub(crate) async fn remove_stray_files(&self) -> anyhow::Result<()> {
        let stored: HashSet<String> = self
            .storage
            .stored_media()
            .await?
            .iter()
            .map(BlobHash::to_string)
            .collect();
        let removed = self.files.remove_all_but(&stored).await?;
        if removed > 0 {
            tracing::info!("[media] deleted {removed} stray files");
        }
        Ok(())
    }

    /// One round: remove what nothing names any more, queue what is newly named, and
    /// fetch the blobs whose time has come.
    pub async fn round(self: &Arc<Self>) -> anyhow::Result<()> {
        let removed = remove_unreferenced(&self.storage, &self.files).await?;
        if removed > 0 {
            tracing::info!("[media] deleted {removed} files that nothing names any more");
        }
        self.storage.queue_named_media().await?;
        let now = i64::try_from(now_millis()).unwrap_or(i64::MAX);
        let mut by_owner: HashMap<Pubkey, Vec<MediaJob>> = HashMap::new();
        for job in self.storage.due_media(now, ROUND_JOBS).await? {
            by_owner.entry(job.owner.clone()).or_default().push(job);
        }
        let slots = Arc::new(Semaphore::new(CONCURRENT_OWNERS));
        let mut fetches = JoinSet::new();
        for (owner, jobs) in by_owner {
            let (worker, slots) = (self.clone(), slots.clone());
            fetches.spawn(async move {
                let Ok(_slot) = slots.acquire().await else {
                    return;
                };
                if let Err(e) = worker.fetch_for(&owner, jobs).await {
                    tracing::error!("[media] fetching for {} failed: {e}", short_id(&owner));
                }
            });
        }
        while fetches.join_next().await.is_some() {}
        Ok(())
    }

    /// Fetch `jobs`, the blobs `owner` names, from the devices of `owner`.
    async fn fetch_for(&self, owner: &Pubkey, jobs: Vec<MediaJob>) -> anyhow::Result<()> {
        let node_ids = self
            .storage
            .get_device_node_ids(owner)
            .await?
            .unwrap_or_default();
        let mut devices = Devices {
            endpoint: self.endpoint.clone(),
            quota: &self.quota,
            owner,
            node_ids,
            connections: HashMap::new(),
        };
        let mut unreachable = false;
        for job in jobs {
            if unreachable {
                self.retry_later(&job).await?;
                continue;
            }
            // Only a blob of at most this size can fit; the room is checked again, and
            // reserved, once the device proved the blob's size.
            let room = self.quota.room(owner).await?;
            if room == 0 {
                let at = millis_from_now(FULL_RETRY_DELAY);
                self.storage.postpone_media(&job.hash, at, false).await?;
                continue;
            }
            let preferred = self.provider_of(&job).await?;
            let fetched = devices
                .fetch(&job.hash, preferred.as_ref(), self.max_file)
                .await;
            match fetched {
                // The reservation is released once the row records the size.
                Ok((bytes, _reservation)) => self.keep(&job.hash, &bytes).await?,
                Err(FetchError::TooLarge(size)) => {
                    self.storage.mark_media_refused(&job.hash, size).await?;
                }
                // It fits once other media of the user or of the server is gone.
                Err(FetchError::NoRoom) => {
                    let at = millis_from_now(FULL_RETRY_DELAY);
                    self.storage.postpone_media(&job.hash, at, false).await?;
                }
                Err(FetchError::Unreachable) => {
                    unreachable = true;
                    self.retry_later(&job).await?;
                }
                Err(FetchError::Failed(reason)) => {
                    tracing::debug!("[media] {} was not fetched: {reason}", job.hash);
                    self.retry_later(&job).await?;
                }
            }
        }
        Ok(())
    }

    /// Store the fetched `bytes` of `hash` if they are a picture, a video or a sound.
    async fn keep(&self, hash: &BlobHash, bytes: &[u8]) -> anyhow::Result<()> {
        let size = bytes.len() as u64;
        let Some(mime_type) = sniff(bytes) else {
            return self.storage.mark_media_refused(hash, size).await;
        };
        self.files.write(hash, bytes).await?;
        if self
            .storage
            .mark_media_stored(hash, mime_type, size)
            .await?
        {
            tracing::info!("[media] stored {hash} ({mime_type}, {size} bytes)");
        } else {
            // What named it was deleted while it arrived.
            self.files.remove(hash).await;
        }
        Ok(())
    }

    async fn retry_later(&self, job: &MediaJob) -> anyhow::Result<()> {
        let at = millis_from_now(retry_delay(job.attempts));
        self.storage.postpone_media(&job.hash, at, true).await
    }

    /// The device the post of `job` names as the holder of the blob, in the blob's ticket.
    /// Only its NodeId is used, and only if it is a device of the user.
    async fn provider_of(&self, job: &MediaJob) -> anyhow::Result<Option<Pubkey>> {
        let Some(post_id) = &job.post else {
            return Ok(None);
        };
        let Some(post) = self.storage.get_post(&job.owner, post_id).await? else {
            return Ok(None);
        };
        let ticket = post.media.iter().find_map(|attachment| {
            if attachment.hash == job.hash {
                return Some(&attachment.ticket);
            }
            let poster = attachment.poster.as_ref()?;
            (poster.hash == job.hash).then_some(&poster.ticket)
        });
        Ok(ticket
            .filter(|ticket| ticket.len() <= MAX_BLOB_TICKET_LEN)
            .and_then(|ticket| ticket.parse::<BlobTicket>().ok())
            .map(|ticket| Pubkey::from(ticket.addr().id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types_are_read_from_the_first_bytes() {
        let iso = |brand: &[u8; 4]| [&[0, 0, 0, 0x18][..], b"ftyp", brand, &[0; 8]].concat();
        let riff = |kind: &[u8; 4]| [&b"RIFF"[..], &[0; 4], kind, &[0; 8]].concat();
        for (bytes, expected) in [
            (vec![0xff, 0xd8, 0xff, 0xe0, 0, 0x10], Some("image/jpeg")),
            (b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec(), Some("image/png")),
            (b"GIF89a\x01\0".to_vec(), Some("image/gif")),
            (riff(b"WEBP"), Some("image/webp")),
            (riff(b"WAVE"), Some("audio/wav")),
            (riff(b"AVI "), None),
            (iso(b"isom"), Some("video/mp4")),
            (iso(b"mp42"), Some("video/mp4")),
            (iso(b"qt  "), Some("video/mp4")),
            (iso(b"M4A "), Some("audio/mp4")),
            (iso(b"avif"), Some("image/avif")),
            (iso(b"heic"), None),
            (vec![0x1a, 0x45, 0xdf, 0xa3, 1, 0], Some("video/webm")),
            (b"OggS\0\x02".to_vec(), Some("audio/ogg")),
            (b"fLaC\0\0".to_vec(), Some("audio/flac")),
            (b"ID3\x04\0".to_vec(), Some("audio/mpeg")),
            (vec![0xff, 0xfb, 0x90, 0x64], Some("audio/mpeg")),
            (vec![0xff, 0xf1, 0x50, 0x80], Some("audio/aac")),
            // What a browser would run or lay out is of no type.
            (b"<!DOCTYPE html><script>".to_vec(), None),
            (b"<svg xmlns=\"http://www.w3.org/2000/svg\">".to_vec(), None),
            (b"%PDF-1.7".to_vec(), None),
            (b"PK\x03\x04".to_vec(), None),
            (vec![0xff, 0xff, 0xff, 0xff], None),
            (vec![0xff, 0xfb, 0xf0, 0x64], None),
            (vec![0xff, 0xf1, 0x7c, 0x80], None),
            (vec![0xff, 0xfb], None),
            (vec![0xff], None),
            (Vec::new(), None),
        ] {
            assert_eq!(sniff(&bytes), expected, "{bytes:02x?}");
        }
    }

    #[tokio::test]
    async fn reservations_keep_concurrent_fetches_within_the_limits() {
        let storage = Arc::new(Storage::open_in_memory().await.unwrap());
        let (a, b) = (
            crate::test_util::TestUser::new(1).master_pubkey,
            crate::test_util::TestUser::new(2).master_pubkey,
        );
        let quota = Arc::new(Quota::new(storage, 100, 150));

        // Two fetches of 100 bytes at the same time: only one fits into 150.
        let reserve = |owner: Pubkey| {
            let quota = quota.clone();
            tokio::spawn(async move { quota.reserve(&owner, 100).await.unwrap() })
        };
        let (first, second) = (reserve(a.clone()), reserve(b.clone()));
        let (first, second) = (first.await.unwrap(), second.await.unwrap());
        assert_eq!(first.is_some() as u8 + second.is_some() as u8, 1);
        let (held, holder, other) = match first {
            Some(reservation) => (reservation, &a, &b),
            None => (second.unwrap(), &b, &a),
        };
        assert_eq!(quota.room(other).await.unwrap(), 50);
        assert_eq!(quota.room(holder).await.unwrap(), 0, "the limit per user");
        assert!(quota.reserve(other, 51).await.unwrap().is_none());
        let small = quota.reserve(other, 50).await.unwrap();
        assert!(small.is_some());
        assert_eq!(quota.room(other).await.unwrap(), 0);

        // A released reservation frees its room.
        drop(held);
        drop(small);
        assert_eq!(quota.room(holder).await.unwrap(), 100);
        assert!(quota.reserved.lock().unwrap().by_owner.is_empty());
    }

    #[test]
    fn retries_wait_longer_up_to_a_limit() {
        assert_eq!(retry_delay(0), RETRY_DELAY);
        assert_eq!(retry_delay(1), RETRY_DELAY * 2);
        assert_eq!(retry_delay(3), RETRY_DELAY * 8);
        assert_eq!(retry_delay(40), MAX_RETRY_DELAY);
        assert_eq!(retry_delay(-1), RETRY_DELAY);
    }
}
