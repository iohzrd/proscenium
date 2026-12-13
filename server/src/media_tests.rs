//! The media worker against a device that serves blobs over QUIC: two endpoints of this
//! process on 127.0.0.1, without relay or address lookup services.

use crate::config::Config;
use crate::media::{MediaFiles, MediaWorker};
use crate::storage::{RegistrationChange, RegistrationPolicy, Storage};
use crate::test_util::{TestUser, loopback_endpoint, temp_dir};
use iroh::address_lookup::MemoryLookup;
use iroh::protocol::Router;
use iroh::{EndpointAddr, SecretKey, TransportAddr};
use iroh_blobs::store::mem::MemStore;
use iroh_blobs::ticket::BlobTicket;
use protocol::{BlobHash, MediaAttachment, Visibility, now_millis};
use std::sync::Arc;

const URL: &str = "https://server.test";
const MIB: usize = 1024 * 1024;

/// A server's media worker and the device of user 1, which holds blobs.
struct Harness {
    worker: Arc<MediaWorker>,
    storage: Arc<Storage>,
    files: MediaFiles,
    data_dir: std::path::PathBuf,
    device: Router,
    blobs: MemStore,
    user: TestUser,
}

impl Harness {
    /// `media_config` holds lines of the `[media]` section.
    async fn new(media_config: &str) -> Self {
        let user = TestUser::new(1);
        let device = loopback_endpoint(SecretKey::from_bytes(&[101u8; 32])).await;
        assert_eq!(protocol::Pubkey::from(device.id()), user.transport_node_id);
        let server = loopback_endpoint(SecretKey::from_bytes(&[200u8; 32])).await;
        // The server resolves the device's NodeId to its loopback socket address.
        let lookup = MemoryLookup::new();
        lookup.add_endpoint_info(EndpointAddr {
            id: device.id(),
            addrs: device
                .bound_sockets()
                .into_iter()
                .map(TransportAddr::Ip)
                .collect(),
        });
        server.address_lookup().unwrap().add(lookup);

        let blobs = MemStore::new();
        let device = Router::builder(device)
            .accept(
                iroh_blobs::ALPN,
                iroh_blobs::BlobsProtocol::new(&blobs, None),
            )
            .spawn();

        let config = Config::parse(&format!(
            "[server]\npublic_url = \"{URL}\"\n[media]\n{media_config}"
        ))
        .unwrap();
        let storage = Arc::new(Storage::open_in_memory().await.unwrap());
        let data_dir = temp_dir("media");
        let files = MediaFiles::open(&data_dir).unwrap();
        let worker = MediaWorker::new(server, storage.clone(), files.clone(), &config.media);
        let harness = Self {
            worker,
            storage,
            files,
            data_dir,
            device,
            blobs,
            user,
        };
        harness.register(&harness.user).await;
        harness
    }

    async fn register(&self, user: &TestUser) {
        let request = user.registration(URL, now_millis(), Visibility::Public, None);
        let policy = RegistrationPolicy {
            registration_open: true,
            max_registered_users: 100,
        };
        self.storage
            .apply_registration_change(&RegistrationChange::Register(&request), &policy)
            .await
            .unwrap();
    }

    /// Put `bytes` on the device and return the attachment that names them, with a
    /// declared type that is not theirs.
    async fn attach(&self, filename: &str, bytes: Vec<u8>) -> MediaAttachment {
        let size = bytes.len() as u64;
        let tag = self.blobs.add_bytes(bytes).await.unwrap();
        let addr = EndpointAddr::new(self.device.endpoint().id());
        MediaAttachment {
            hash: BlobHash::from(*tag.hash.as_bytes()),
            ticket: BlobTicket::new(addr, tag.hash, tag.format).to_string(),
            mime_type: "text/html".to_string(),
            filename: filename.to_string(),
            size,
            poster: None,
        }
    }

    /// Store a post of `user` with `media`.
    async fn post(&self, user: &TestUser, media: Vec<MediaAttachment>) -> protocol::Post {
        let post = user.post_with_media("post", now_millis(), media);
        self.storage
            .insert_posts(&user.master_pubkey, std::slice::from_ref(&post), 100)
            .await
            .unwrap();
        post
    }

    fn stored_file(&self, hash: &BlobHash) -> Option<Vec<u8>> {
        std::fs::read(self.files.path(hash)).ok()
    }

    async fn state(&self, hash: &BlobHash) -> Option<(String, i64, i64)> {
        self.storage.media_state(hash).await
    }

    async fn shutdown(self) {
        self.device.shutdown().await.unwrap();
        std::fs::remove_dir_all(&self.data_dir).unwrap();
    }
}

/// `len` bytes that start as a PNG file does.
fn png(len: usize, fill: u8) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.resize(len, fill);
    bytes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn media_is_fetched_from_the_authors_device_and_kept_by_its_real_type() {
    let harness = Harness::new("max_file_mb = 1\n").await;
    let picture = harness.attach("cat.png", png(5000, 1)).await;
    let page = harness
        .attach(
            "page.png",
            b"<!DOCTYPE html><script>alert(1)</script>".to_vec(),
        )
        .await;
    let large = harness.attach("large.png", png(MIB + 1, 2)).await;
    let post = harness
        .post(
            &harness.user,
            vec![picture.clone(), page.clone(), large.clone()],
        )
        .await;

    harness.worker.round().await.unwrap();

    // The picture is stored under the type its bytes have, not the declared one.
    assert_eq!(harness.stored_file(&picture.hash), Some(png(5000, 1)));
    assert_eq!(
        harness
            .storage
            .get_served_media(&picture.hash)
            .await
            .unwrap()
            .as_deref(),
        Some("image/png")
    );
    // A page named as a picture, and a file above the limit, are refused for good.
    for refused in [&page, &large] {
        assert_eq!(harness.stored_file(&refused.hash), None);
        let (state, _, size) = harness.state(&refused.hash).await.unwrap();
        assert_eq!((state.as_str(), size), ("refused", refused.size as i64));
        assert_eq!(
            harness
                .storage
                .get_served_media(&refused.hash)
                .await
                .unwrap(),
            None
        );
    }
    assert_eq!(harness.storage.media_bytes().await.unwrap(), 5000);

    // Another round fetches nothing again.
    harness.worker.round().await.unwrap();
    assert!(
        harness
            .storage
            .due_media(i64::MAX, 10)
            .await
            .unwrap()
            .is_empty()
    );

    // With the post gone, the next round deletes the file.
    harness
        .storage
        .apply_tombstones(&post.author, std::slice::from_ref(&post.id))
        .await
        .unwrap();
    harness.worker.round().await.unwrap();
    assert_eq!(harness.stored_file(&picture.hash), None);
    assert_eq!(harness.state(&picture.hash).await, None);

    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn media_waits_for_room_and_for_devices_that_do_not_answer() {
    let harness = Harness::new("max_user_mb = 1\n").await;
    let first = harness.attach("first.png", png(MIB * 3 / 5, 1)).await;
    let first_post = harness.post(&harness.user, vec![first.clone()]).await;
    harness.worker.round().await.unwrap();
    assert!(harness.stored_file(&first.hash).is_some());

    // The second file does not fit beside the first: it waits, and is not counted as a
    // failed attempt.
    let second = harness.attach("second.png", png(MIB * 3 / 5, 2)).await;
    harness.post(&harness.user, vec![second.clone()]).await;
    harness.worker.round().await.unwrap();
    assert_eq!(harness.stored_file(&second.hash), None);
    let (state, attempts, _) = harness.state(&second.hash).await.unwrap();
    assert_eq!((state.as_str(), attempts), ("pending", 0));
    assert!(
        harness
            .storage
            .due_media(i64::try_from(now_millis()).unwrap(), 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Once the first is gone and its time has come, it is fetched.
    harness
        .storage
        .apply_tombstones(&first_post.author, std::slice::from_ref(&first_post.id))
        .await
        .unwrap();
    harness
        .storage
        .postpone_media(&second.hash, 0, false)
        .await
        .unwrap();
    harness.worker.round().await.unwrap();
    assert_eq!(harness.stored_file(&first.hash), None);
    assert!(harness.stored_file(&second.hash).is_some());

    // A blob no device of the author sends, and one of an author whose device does not
    // answer, are tried again later.
    let mut missing = harness.attach("missing.png", png(100, 3)).await;
    missing.hash = BlobHash::from([7; 32]);
    harness.post(&harness.user, vec![missing.clone()]).await;
    let away = TestUser::new(2);
    harness.register(&away).await;
    let mut unreachable = missing.clone();
    unreachable.hash = BlobHash::from([8; 32]);
    harness.post(&away, vec![unreachable.clone()]).await;
    harness.worker.round().await.unwrap();
    for hash in [&missing.hash, &unreachable.hash] {
        let (state, attempts, _) = harness.state(hash).await.unwrap();
        assert_eq!((state.as_str(), attempts), ("pending", 1), "{hash}");
    }
    assert!(
        harness
            .storage
            .due_media(i64::try_from(now_millis()).unwrap(), 10)
            .await
            .unwrap()
            .is_empty()
    );

    harness.shutdown().await;
}

#[tokio::test]
async fn stray_files_are_deleted_when_the_worker_starts() {
    let harness = Harness::new("").await;
    let picture = harness.attach("cat.png", png(100, 1)).await;
    harness.post(&harness.user, vec![picture.clone()]).await;
    harness.worker.round().await.unwrap();
    let dir = harness.data_dir.join("media");
    std::fs::write(dir.join(format!("{}.tmp", BlobHash::from([1; 32]))), b"x").unwrap();
    std::fs::write(dir.join(BlobHash::from([2; 32]).to_string()), b"x").unwrap();

    harness.worker.remove_stray_files().await.unwrap();

    let left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, [picture.hash.to_string()]);
    harness.shutdown().await;
}
