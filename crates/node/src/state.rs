use crate::call::CallHandler;
use crate::dm::DmHandler;
use crate::gossip::GossipService;
use crate::host::Host;
use crate::peer::PeerHandler;
use crate::stage::StageHandler;
use crate::storage::Storage;
use iroh::{Endpoint, SecretKey, protocol::Router};
use iroh_blobs::{BlobsProtocol, store::fs::FsStore};
use protocol::Pubkey;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Commands sent to the peer sync task to trigger on-demand syncs.
pub enum SyncCommand {
    /// Sync a specific peer immediately (e.g. after following).
    SyncPeer(Pubkey),
    /// Sync all followed peers immediately (e.g. app foreground, manual refresh).
    SyncAll,
}

/// Cryptographic identity and key material for this node.
/// Wrapped in `SharedIdentity` (Arc<RwLock<Identity>>) so `setup::replace_identity` can
/// replace it in place.
pub struct Identity {
    /// The master key. It is the user's identity and signs all of the user's content.
    /// Every device of the user holds it. `SecretKey` zeroizes its bytes when dropped;
    /// `to_bytes` returns a copy for the recovery phrase and the link bundle.
    pub master_key: SecretKey,
    /// Master public key string (the user ID).
    pub master_pubkey: Pubkey,
    /// Secret key of this device's iroh endpoint, generated at random for each device.
    pub transport_key: SecretKey,
    /// Transport NodeId string (the public key of `transport_key`).
    pub transport_node_id: Pubkey,
}

impl Identity {
    pub fn new(master_key: SecretKey, transport_key: SecretKey) -> Self {
        Self {
            master_pubkey: Pubkey::from(master_key.public()),
            master_key,
            transport_node_id: Pubkey::from(transport_key.public()),
            transport_key,
        }
    }
}

/// Prints the public fields only.
impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("master_pubkey", &self.master_pubkey)
            .field("transport_node_id", &self.transport_node_id)
            .finish_non_exhaustive()
    }
}

/// Shared, mutable identity -- the canonical source for all key material.
pub type SharedIdentity = Arc<tokio::sync::RwLock<Identity>>;

/// Networking and protocol state that gets rebuilt when the identity is replaced.
pub struct NetworkStack {
    /// The blob store. `router` closes it when it shuts down.
    pub(crate) blob_store: FsStore,
    pub(crate) endpoint: Endpoint,
    pub(crate) gossip: GossipService,
    pub(crate) dm: DmHandler,
    pub(crate) call: CallHandler,
    pub(crate) peer: PeerHandler,
    pub(crate) stage: StageHandler,
    pub(crate) blobs: BlobsProtocol,
    pub(crate) sync_tx: mpsc::Sender<SyncCommand>,
    pub(crate) shutdown: CancellationToken,
    pub(crate) router: Router,
    /// Asks the blob store's garbage collection for a media cleanup.
    pub(crate) media_cleanup: crate::media_cleanup::MediaCleanup,
}

/// The state of a running node, returned by `crate::start`.
pub struct AppState {
    pub(crate) host: Host,
    /// Directory of the database, the key files and the blob store.
    pub(crate) data_dir: PathBuf,
    pub(crate) identity: SharedIdentity,
    pub(crate) storage: Arc<Storage>,
    pub(crate) http_client: reqwest::Client,
    pub(crate) net: std::sync::RwLock<NetworkStack>,
    /// Set when the exit path has started shutting the network down.
    pub(crate) exit_started: AtomicBool,
    /// Set while `setup::replace_identity` runs.
    pub(crate) replacing_identity: AtomicBool,
    /// Set when the user was asked whether to delete the data of this device after
    /// another device removed it. The question is asked once per process.
    pub(crate) removal_prompted: AtomicBool,
    /// When the node last asked to follow again the users whose device does not serve
    /// the local user (`access`).
    pub(crate) asked: crate::access::Asked,
}

impl AppState {
    /// Read access to the current network stack.
    ///
    /// A poisoned lock is read anyway: the only writer, `replace_net`, assigns a whole
    /// `NetworkStack`, so the value is complete even if a thread panicked while holding
    /// the lock.
    fn net(&self) -> std::sync::RwLockReadGuard<'_, NetworkStack> {
        self.net
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn endpoint(&self) -> Endpoint {
        self.net().endpoint.clone()
    }

    pub fn gossip(&self) -> GossipService {
        self.net().gossip.clone()
    }

    pub fn dm(&self) -> DmHandler {
        self.net().dm.clone()
    }

    pub fn call(&self) -> CallHandler {
        self.net().call.clone()
    }

    pub fn peer(&self) -> PeerHandler {
        self.net().peer.clone()
    }

    pub fn stage(&self) -> StageHandler {
        self.net().stage.clone()
    }

    pub fn blobs(&self) -> BlobsProtocol {
        self.net().blobs.clone()
    }

    pub fn blob_store(&self) -> FsStore {
        self.net().blob_store.clone()
    }

    pub(crate) fn media_cleanup(&self) -> crate::media_cleanup::MediaCleanup {
        self.net().media_cleanup.clone()
    }

    pub fn sync_tx(&self) -> mpsc::Sender<SyncCommand> {
        self.net().sync_tx.clone()
    }

    pub fn shutdown(&self) -> CancellationToken {
        self.net().shutdown.clone()
    }

    pub fn router(&self) -> Router {
        self.net().router.clone()
    }

    /// Store `net` as the current network stack. The previous stack is dropped after
    /// the lock is released.
    pub fn replace_net(&self, net: NetworkStack) {
        let previous = {
            let mut current = self
                .net
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::replace(&mut *current, net)
        };
        drop(previous);
    }

    pub(crate) fn new(
        host: Host,
        data_dir: PathBuf,
        identity: SharedIdentity,
        storage: Arc<Storage>,
        http_client: reqwest::Client,
        net: NetworkStack,
    ) -> Self {
        Self {
            host,
            data_dir,
            identity,
            storage,
            http_client,
            net: std::sync::RwLock::new(net),
            exit_started: AtomicBool::new(false),
            replacing_identity: AtomicBool::new(false),
            removal_prompted: AtomicBool::new(false),
            asked: crate::access::Asked::default(),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use iroh::endpoint::{Builder, PortmapperConfig, presets};
    use iroh::{Endpoint, SecretKey};

    /// A builder for an endpoint bound to an ephemeral UDP port on 127.0.0.1 only, without
    /// relay, address lookup or port mapping, that accepts `alpn`. Its TLS provider is the
    /// one the node's endpoint uses.
    pub(crate) fn loopback_builder(secret_key: SecretKey, alpn: &[u8]) -> Builder {
        Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .alpns(vec![alpn.to_vec()])
            .portmapper_config(PortmapperConfig::Disabled)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .expect("valid bind address")
    }

    /// The endpoint of `loopback_builder`, bound.
    pub(crate) async fn loopback_endpoint(secret_key: SecretKey, alpn: &[u8]) -> Endpoint {
        loopback_builder(secret_key, alpn)
            .bind()
            .await
            .expect("bind loopback endpoint")
    }
}
