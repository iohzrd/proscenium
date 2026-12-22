use crate::error::{AppError, CmdResult};
use crate::state::AppState;
use futures_lite::StreamExt;
use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointAddr};
use iroh_blobs::api::blobs::BlobStatus;
use iroh_blobs::api::remote::{GetProgressItem, Remote};
use iroh_blobs::get::request::{get_blob, get_verified_size};
use iroh_blobs::{BlobFormat, Hash, HashAndFormat, store::fs::FsStore, ticket::BlobTicket};
use protocol::{
    BlobHash, MAX_BLOB_SIZE, MAX_BLOB_TICKET_LEN, MAX_POSTER_SIDE, MAX_POSTER_SIZE,
    MediaAttachment, Poster, now_millis,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::Semaphore;

/// Time limit for connecting to the node named in a ticket.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Time limit for the size request that precedes a download.
const SIZE_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// A download into the store is aborted if it receives no data within this time.
const TRANSFER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Time limit for one download the user requested.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Time limit for one automatic download (a size limit is given), which a stranger's
/// post or message starts without a click.
const AUTOMATIC_TRANSFER_TIMEOUT: Duration = Duration::from_secs(2 * 60);

fn check_size_limit(size: u64, max_size: u64) -> Result<(), AppError> {
    if size > max_size {
        return Err(format!("blob too large: {size} bytes (max {max_size} bytes)").into());
    }
    Ok(())
}

/// Return an error if a blob of `size` bytes is larger than `MAX_BLOB_SIZE`.
fn check_blob_size(size: u64) -> Result<(), AppError> {
    check_size_limit(size, MAX_BLOB_SIZE as u64)
}

/// Parse a ticket for a single raw blob. Hash sequences (collections) are rejected: their
/// total size is not bounded by the size of the root blob.
pub(super) fn parse_ticket(s: &str) -> Result<BlobTicket, AppError> {
    if s.len() > MAX_BLOB_TICKET_LEN {
        return Err("blob ticket is too long".into());
    }
    let ticket = s
        .parse::<BlobTicket>()
        .map_err(|e| AppError::Other(format!("invalid blob ticket: {e}")))?;
    if ticket.format() != BlobFormat::Raw {
        return Err("blob ticket does not name a single raw blob".into());
    }
    Ok(ticket)
}

/// Blob transfers running at the same time, per class: automatic loads (a size limit
/// is given) and loads the user requested (Load, Save As, Refetch). The frontend requests
/// the media of every visible post and message, so without a limit a stranger's messages
/// with many attachments start that many concurrent 10 MiB downloads; the separate class
/// keeps a requested load from waiting behind automatic ones. A load takes its slot
/// before it connects to the provider, so a load that waits holds no connection.
const MAX_CONCURRENT_TRANSFERS: usize = 4;
static AUTOMATIC_TRANSFER_SLOTS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_TRANSFERS);
static REQUESTED_TRANSFER_SLOTS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_TRANSFERS);
/// Address of `endpoint` for a blob ticket: its NodeId and home relay URL, without direct
/// addresses. Tickets end up in signed posts and avatars that followers and discovery
/// servers store and serve, and direct addresses would publish the device's LAN and public
/// IP addresses. A fetcher reaches the device through the relay or iroh address lookup.
fn ticket_addr(endpoint: &Endpoint) -> EndpointAddr {
    let addr = EndpointAddr::new(endpoint.id());
    match endpoint.addr().relay_urls().next() {
        Some(relay_url) => addr.with_relay_url(relay_url.clone()),
        None => addr,
    }
}

/// Add `data`, which the user attaches to a post or message or makes their avatar, to the
/// blob store, untagged: it is recorded as downloaded now, so a cleanup keeps it as long
/// as the retention keeps downloads, and once an own post, a sent message or the avatar
/// names it, as long as that does (`Storage::referenced_media`). The record is written
/// before the blob is added, so that a cleanup running meanwhile keeps it.
async fn add_own_blob(state: &AppState, data: Vec<u8>) -> CmdResult<Hash> {
    let hash = Hash::new(&data);
    state
        .storage
        .record_media_download(&BlobHash::from(*hash.as_bytes()), now_millis())
        .await?;
    let tag = state.blob_store().add_bytes(data).temp_tag().await?;
    debug_assert_eq!(tag.hash(), hash);
    Ok(tag.hash())
}

/// Add `data` to the blob store as the attachment `filename` of type `mime_type`.
async fn add_named_blob(
    state: &AppState,
    data: Vec<u8>,
    filename: &str,
    mime_type: &str,
) -> CmdResult<MediaAttachment> {
    let size = data.len() as u64;
    check_blob_size(size)?;
    let hash = add_own_blob(state, data).await?;
    let ticket = BlobTicket::new(ticket_addr(&state.endpoint()), hash, BlobFormat::Raw);
    log::info!("[blob] added blob {hash} ({size} bytes)");
    Ok(MediaAttachment {
        hash: BlobHash::from(*hash.as_bytes()),
        ticket: ticket.to_string(),
        mime_type: mime_type.to_string(),
        filename: filename.to_string(),
        size,
        poster: None,
    })
}

/// Read the blob from the local store. Returns `None` unless the store holds all of it.
///
/// A store last open on an earlier boot without a clean shutdown, as after every reboot on
/// Android, which stops the app without one, may have lost writes that were never synced.
/// It lists its complete blobs as partial until each is loaded, which checks the blob's
/// files and makes it complete again if they hold all of it. Observing a partial blob
/// loads it.
async fn read_local_blob(blob_store: &FsStore, hash: Hash) -> CmdResult<Option<Vec<u8>>> {
    let status = blob_store
        .status(hash)
        .await
        .map_err(|e| AppError::Other(format!("blob store status request failed: {e}")))?;
    let size = match status {
        BlobStatus::Complete { size } => size,
        BlobStatus::Partial { .. } => {
            let bitfield = blob_store.observe(hash).await?;
            if !bitfield.is_complete() {
                return Ok(None);
            }
            bitfield.size()
        }
        BlobStatus::NotFound => return Ok(None),
    };
    check_blob_size(size)?;
    let bytes = blob_store.get_bytes(hash).await?;
    Ok(Some(bytes.into()))
}

/// Connect to the node named in `ticket` and request the size of the blob. The caller
/// holds a transfer slot.
///
/// The provider answers with the last chunk and its hash path, which proves the size for
/// this hash, so a blob above `max_size` is rejected before its content is requested.
async fn connect_and_check_size(
    endpoint: &Endpoint,
    ticket: &BlobTicket,
    max_size: u64,
) -> CmdResult<(Connection, u64)> {
    let hash = ticket.hash();
    let conn = tokio::time::timeout(
        CONNECT_TIMEOUT,
        endpoint.connect(ticket.addr().clone(), iroh_blobs::ALPN),
    )
    .await
    .map_err(|_| "timed out connecting to the blob provider")??;
    let (size, _stats) =
        tokio::time::timeout(SIZE_REQUEST_TIMEOUT, get_verified_size(&conn, &hash))
            .await
            .map_err(|_| "timed out requesting the blob size")??;
    check_size_limit(size, max_size)?;
    Ok((conn, size))
}

/// Download the parts of the blob that the local store lacks, from `conn` into the store.
///
/// Returns an error, which stops the transfer, if no data arrives within
/// `TRANSFER_IDLE_TIMEOUT`, if the whole transfer exceeds `limit`, or if the provider
/// sends more payload than `size`.
async fn download_to_store(
    remote: &Remote,
    conn: Connection,
    hash: Hash,
    size: u64,
    limit: Duration,
) -> CmdResult<()> {
    let progress = remote.fetch(conn, HashAndFormat::raw(hash));
    let mut stream = std::pin::pin!(progress.stream());
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let idle_deadline = tokio::time::Instant::now() + TRANSFER_IDLE_TIMEOUT;
        let Ok(item) = tokio::time::timeout_at(deadline.min(idle_deadline), stream.next()).await
        else {
            return Err(if deadline < idle_deadline {
                "blob download exceeded its time limit".into()
            } else {
                "blob provider sent no data in time".into()
            });
        };
        match item {
            Some(GetProgressItem::Progress(received)) if received > size => {
                return Err("blob provider sent more data than the blob size".into());
            }
            Some(GetProgressItem::Progress(_)) => {}
            Some(GetProgressItem::Done(_)) => return Ok(()),
            Some(GetProgressItem::Error(e)) => return Err(e.into()),
            None => return Err("blob download ended without a result".into()),
        }
    }
}

/// Download the whole blob from `conn` into memory, without reading or writing the local
/// store. Every received chunk is verified against the blob hash. Returns an error if the
/// transfer exceeds `TRANSFER_TIMEOUT` or the received length differs from `size`.
async fn download_to_memory(conn: Connection, hash: Hash, size: u64) -> CmdResult<Vec<u8>> {
    let bytes = tokio::time::timeout(TRANSFER_TIMEOUT, get_blob(conn, hash).bytes())
        .await
        .map_err(|_| "blob download timed out")??;
    if bytes.len() as u64 != size {
        return Err("blob provider sent a different amount of data than the blob size".into());
    }
    Ok(bytes.into())
}

/// Add a blob from the file at `file_path`, which the user chose. The caller makes sure
/// the user chose it: content the node received must not name a file to publish.
///
/// The file size is checked against `MAX_BLOB_SIZE` before the file is read. The
/// attachment is named after the file, with the MIME type its extension implies.
pub async fn add_blob_from_file(
    state: &Arc<AppState>,
    file_path: &Path,
) -> CmdResult<MediaAttachment> {
    let path = file_path.display();
    let read_error = |e: std::io::Error| AppError::Other(format!("failed to read {path}: {e}"));

    let file = tokio::fs::File::open(file_path).await.map_err(read_error)?;
    let metadata = file.metadata().await.map_err(read_error)?;
    if !metadata.is_file() {
        return Err(format!("{path} is not a regular file").into());
    }
    check_blob_size(metadata.len())?;

    // The length can change after the check, so the read stops one byte past the limit.
    let mut data = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_BLOB_SIZE as u64 + 1)
        .read_to_end(&mut data)
        .await
        .map_err(read_error)?;
    check_blob_size(data.len() as u64)?;

    let filename = file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let mime_type = mime_guess::from_path(file_path)
        .first_or_octet_stream()
        .to_string();
    add_named_blob(state, data, &filename, &mime_type).await
}

/// Add the poster of a video the user attached: `jpeg`, a picture of `width` by `height`
/// pixels, at most `MAX_POSTER_SIZE` bytes and `MAX_POSTER_SIDE` pixels a side.
pub async fn add_poster(
    state: &Arc<AppState>,
    jpeg: Vec<u8>,
    width: u32,
    height: u32,
) -> CmdResult<Poster> {
    let size = jpeg.len() as u64;
    if size == 0 {
        return Err("an empty poster".into());
    }
    check_size_limit(size, MAX_POSTER_SIZE)?;
    let sides = 1..=MAX_POSTER_SIDE;
    if !sides.contains(&width) || !sides.contains(&height) {
        return Err(format!("a poster of {width}x{height} pixels is too large").into());
    }
    let hash = add_own_blob(state, jpeg).await?;
    let ticket = BlobTicket::new(ticket_addr(&state.endpoint()), hash, BlobFormat::Raw);
    log::info!("[blob] added poster {hash} ({size} bytes)");
    Ok(Poster {
        hash: BlobHash::from(*hash.as_bytes()),
        ticket: ticket.to_string(),
        size,
        width,
        height,
    })
}

/// Forget the blobs `hashes`, which the user attached and then removed or did not send:
/// a cleanup removes those that nothing stored names, within seconds.
pub async fn discard_blobs(state: &Arc<AppState>, hashes: Vec<BlobHash>) -> CmdResult<()> {
    let marked = state.storage.mark_media_for_removal(&hashes).await?;
    if marked > 0 {
        log::info!("[blob] {marked} discarded blobs to remove");
    }
    Ok(())
}

/// Return the bytes of the blob named by `ticket` if a complete copy is stored, without
/// network access. The frontend reads a picture it already loaded once this way, so that
/// one removed since is not downloaded again behind the user's settings.
pub async fn read_stored_blob(state: &Arc<AppState>, ticket: String) -> CmdResult<Option<Vec<u8>>> {
    let ticket = parse_ticket(&ticket)?;
    read_local_blob(&state.blob_store(), ticket.hash()).await
}

/// Return the bytes of the blob named by `ticket`.
///
/// A complete local copy is returned without network access. Otherwise the blob is
/// downloaded from the node in the ticket into the local store, after that node proved
/// that its size is at most `max_size` (if given) and at most `MAX_BLOB_SIZE`. The
/// frontend passes `max_size` for downloads that start without a click, because the size
/// declared in an attachment is not verified.
pub async fn fetch_blob_bytes(
    state: &Arc<AppState>,
    ticket: String,
    max_size: Option<u64>,
) -> CmdResult<Vec<u8>> {
    let ticket = parse_ticket(&ticket)?;
    let hash = ticket.hash();
    if let Some(bytes) = read_local_blob(&state.blob_store(), hash).await? {
        return Ok(bytes);
    }
    log::info!("[blob] fetching {hash} from remote...");
    let limit = max_size.map_or(MAX_BLOB_SIZE as u64, |max| max.min(MAX_BLOB_SIZE as u64));
    let requested = max_size.is_none();
    let (slots, time_limit) = if requested {
        (&REQUESTED_TRANSFER_SLOTS, TRANSFER_TIMEOUT)
    } else {
        (&AUTOMATIC_TRANSFER_SLOTS, AUTOMATIC_TRANSFER_TIMEOUT)
    };
    let _slot = slots
        .acquire()
        .await
        .map_err(|_| "blob transfer limit closed")?;
    // Another request may have downloaded the blob while this one waited.
    if let Some(bytes) = read_local_blob(&state.blob_store(), hash).await? {
        return Ok(bytes);
    }
    // Recorded before the download starts, so that a media cleanup meanwhile keeps it.
    state
        .storage
        .record_media_download(&BlobHash::from(*hash.as_bytes()), protocol::now_millis())
        .await?;
    let (conn, size) = connect_and_check_size(&state.endpoint(), &ticket, limit).await?;
    download_to_store(state.blobs().remote(), conn, hash, size, time_limit).await?;
    let bytes = read_local_blob(&state.blob_store(), hash)
        .await?
        .ok_or("blob is incomplete after download")?;
    log::info!("[blob] fetched {hash} from remote ({} bytes)", bytes.len());
    Ok(bytes)
}

/// Download the blob named by `ticket` from the node in the ticket and return its bytes,
/// without reading or writing the local store.
///
/// The provider first proves that the size is at most `MAX_BLOB_SIZE`; every received
/// chunk is verified against the blob hash.
pub async fn refetch_blob_bytes(state: &Arc<AppState>, ticket: String) -> CmdResult<Vec<u8>> {
    let ticket = parse_ticket(&ticket)?;
    let hash = ticket.hash();
    log::info!("[blob] downloading {hash} from remote without using the local store...");
    let _slot = REQUESTED_TRANSFER_SLOTS
        .acquire()
        .await
        .map_err(|_| "blob transfer limit closed")?;
    let (conn, size) =
        connect_and_check_size(&state.endpoint(), &ticket, MAX_BLOB_SIZE as u64).await?;
    let bytes = download_to_memory(conn, hash, size).await?;
    log::info!("[blob] downloaded {hash} from remote ({size} bytes)");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::test_util::*;

    #[test]
    fn ticket_must_be_short_and_name_a_raw_blob() {
        let addr = iroh::EndpointAddr::from(iroh::SecretKey::from_bytes(&[5u8; 32]).public());
        let hash = Hash::new(b"content");

        let raw = BlobTicket::new(addr.clone(), hash, BlobFormat::Raw).to_string();
        assert_eq!(parse_ticket(&raw).unwrap().hash(), hash);

        let hash_seq = BlobTicket::new(addr, hash, BlobFormat::HashSeq).to_string();
        assert!(parse_ticket(&hash_seq).is_err());

        assert!(parse_ticket("not a ticket").is_err());
        assert!(parse_ticket(&"a".repeat(MAX_BLOB_TICKET_LEN + 1)).is_err());
    }

    /// Downloads over QUIC between two endpoints of this process, bound to ephemeral
    /// local ports with relays disabled.
    #[tokio::test]
    async fn blob_is_downloaded_only_if_the_proven_size_is_within_the_limit() {
        use iroh::endpoint::presets;
        use iroh::protocol::Router;
        use iroh_blobs::store::mem::MemStore;
        use std::net::{Ipv4Addr, SocketAddr};

        let provider_store = MemStore::new();
        let provider = Endpoint::builder(presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let router = Router::builder(provider.clone())
            .accept(
                iroh_blobs::ALPN,
                iroh_blobs::BlobsProtocol::new(&provider_store, None),
            )
            .spawn();
        // 300,000 bytes: several 16 KiB chunk groups.
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let size = data.len() as u64;
        let hash = provider_store.add_bytes(data.clone()).await.unwrap().hash;
        let port = provider
            .bound_sockets()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .unwrap()
            .port();
        // Tickets the app creates hold no direct address.
        assert_eq!(ticket_addr(&provider).ip_addrs().count(), 0);
        let addr = iroh::EndpointAddr::new(provider.id())
            .with_ip_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let ticket = BlobTicket::new(addr, hash, BlobFormat::Raw);

        let dir = std::env::temp_dir().join(format!("proscenium-blob-test-{}", Id::random()));
        let store = FsStore::load(&dir).await.unwrap();
        let fetcher = Endpoint::builder(presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        assert!(read_local_blob(&store, hash).await.unwrap().is_none());

        // A limit one byte below the blob size: rejected, and nothing is stored.
        assert!(
            connect_and_check_size(&fetcher, &ticket, size - 1)
                .await
                .is_err()
        );
        assert!(read_local_blob(&store, hash).await.unwrap().is_none());

        let (conn, proven_size) = connect_and_check_size(&fetcher, &ticket, size)
            .await
            .unwrap();
        assert_eq!(proven_size, size);
        // A transfer that reports more payload than the given size is stopped.
        assert!(
            download_to_store(
                store.remote(),
                conn.clone(),
                hash,
                size - 1,
                TRANSFER_TIMEOUT
            )
            .await
            .is_err()
        );
        download_to_store(store.remote(), conn.clone(), hash, size, TRANSFER_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(read_local_blob(&store, hash).await.unwrap().unwrap(), data);

        assert_eq!(download_to_memory(conn, hash, size).await.unwrap(), data);

        fetcher.close().await;
        router.shutdown().await.unwrap();
        store.shutdown().await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A store left with a record of its last run that it cannot read counts as having
    /// been open when the machine went down (iroh-blobs' `run::record`), as one left on
    /// an earlier boot does, and lists its complete blobs as partial until they are
    /// loaded. A blob its files hold whole is read all the same; one whose data lost a
    /// write is not.
    #[tokio::test]
    async fn blobs_are_read_after_the_store_was_left_open_when_the_machine_went_down() {
        let dir = std::env::temp_dir().join(format!("proscenium-recovery-test-{}", Id::random()));
        // Above the 16 KiB that iroh-blobs keeps in its database rather than in files.
        let whole: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let damaged: Vec<u8> = (0..100_000u32).map(|i| (i % 241) as u8).collect();
        let store = FsStore::load(&dir).await.unwrap();
        let whole_hash = store.add_bytes(whole.clone()).await.unwrap().hash;
        let damaged_hash = store.add_bytes(damaged).await.unwrap().hash;
        store.shutdown().await.unwrap();

        // The record of the open run, where iroh-blobs keeps it until a clean shutdown.
        let db = redb::Database::create(dir.join("blobs.db")).unwrap();
        let tx = db.begin_write().unwrap();
        tx.open_table(redb::TableDefinition::<&str, &[u8]>::new("meta-0"))
            .unwrap()
            .insert("run", b"unreadable".as_slice())
            .unwrap();
        tx.commit().unwrap();
        drop(db);
        let data_file = dir
            .join("data")
            .join(format!("{}.data", damaged_hash.to_hex()));
        let mut lost_write = std::fs::read(&data_file).unwrap();
        lost_write[50 * 1024..51 * 1024].fill(0);
        std::fs::write(&data_file, lost_write).unwrap();

        let store = FsStore::load(&dir).await.unwrap();
        assert!(matches!(
            store.status(whole_hash).await.unwrap(),
            BlobStatus::Partial { .. }
        ));
        assert_eq!(
            read_local_blob(&store, whole_hash).await.unwrap().unwrap(),
            whole
        );
        assert!(matches!(
            store.status(whole_hash).await.unwrap(),
            BlobStatus::Complete { size: 100_000 }
        ));
        assert!(
            read_local_blob(&store, damaged_hash)
                .await
                .unwrap()
                .is_none()
        );

        store.shutdown().await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn blob_size_limit_is_inclusive() {
        assert!(check_blob_size(MAX_BLOB_SIZE as u64).is_ok());
        assert!(check_blob_size(MAX_BLOB_SIZE as u64 + 1).is_err());
    }
}
