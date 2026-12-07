use anyhow::Context;
use iroh::protocol::Router;
use iroh::{Endpoint, SecretKey};
use iroh_gossip::Gossip;
use proscenium_types::key_file;
use std::path::Path;
use std::time::Duration;

/// Time allowed for `Router::shutdown` before the process exits anyway.
const ROUTER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Node {
    pub endpoint: Endpoint,
    pub gossip: Gossip,
    /// Owns the accept loop. The loop is aborted when the last `Router` clone is dropped.
    router: Router,
}

/// File of the server's endpoint key in the data directory.
const KEY_FILE: &str = "server.key";

/// Read the 32-byte secret key at `path`, or create the file with a new random key.
/// A temporary file of an interrupted earlier write is deleted first.
fn load_or_create_key(path: &Path) -> anyhow::Result<SecretKey> {
    if let (Some(dir), Some(name)) = (path.parent(), path.file_name()) {
        for stale in key_file::stale_temp_files(dir, &[&name.to_string_lossy()]) {
            std::fs::remove_file(&stale)
                .with_context(|| format!("failed to delete {}", stale.display()))?;
        }
    }
    if let Some(bytes) = key_file::read_key_file(path)
        .with_context(|| format!("failed to read {}", path.display()))?
    {
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let mut key_bytes = [0u8; 32];
    getrandom::fill(&mut key_bytes)
        .map_err(|e| anyhow::anyhow!("failed to generate random key: {e}"))?;
    key_file::write_secret_file(path, &key_bytes)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(SecretKey::from_bytes(&key_bytes))
}

impl Node {
    pub async fn start(data_dir: &Path) -> anyhow::Result<Self> {
        let secret_key = load_or_create_key(&data_dir.join(KEY_FILE))?;

        let endpoint = Endpoint::builder(iroh::endpoint::presets::N0)
            .secret_key(secret_key)
            .bind()
            .await?;

        tracing::info!("server node ID: {}", endpoint.id());
        Ok(Self::spawn(endpoint))
    }

    /// Start gossip and the accept loop on a bound endpoint.
    ///
    /// Only the gossip ALPN is accepted: `Router::spawn` sets the endpoint's ALPNs to
    /// those with a registered handler. The peer ALPN is used for outgoing sync
    /// connections only.
    pub(crate) fn spawn(endpoint: Endpoint) -> Self {
        let gossip = Gossip::builder()
            .max_message_size(proscenium_types::GOSSIP_MAX_MESSAGE_SIZE)
            .max_peer_streams(proscenium_types::GOSSIP_MAX_PEER_STREAMS)
            .spawn(endpoint.clone());

        let router = Router::builder(endpoint.clone())
            .accept(iroh_gossip::ALPN, gossip.clone())
            .spawn();

        Self {
            endpoint,
            gossip,
            router,
        }
    }

    /// Stop the accept loop, shut down the gossip handler and close the endpoint.
    pub async fn shutdown(&self) {
        match tokio::time::timeout(ROUTER_SHUTDOWN_TIMEOUT, self.router.shutdown()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!("iroh router task failed: {e}"),
            Err(_) => tracing::warn!(
                "iroh router shutdown did not finish within {}s",
                ROUTER_SHUTDOWN_TIMEOUT.as_secs()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "proscenium-server-test-{name}-{:016x}",
            u64::from_le_bytes(suffix)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn key_file_is_created_once_with_owner_only_mode() {
        let dir = temp_dir("key");
        let path = dir.join(KEY_FILE);
        let stale = dir.join("server.key.0011223344556677.tmp");
        std::fs::write(&stale, [1u8; 32]).unwrap();
        let created = load_or_create_key(&path).unwrap();
        let loaded = load_or_create_key(&path).unwrap();
        assert_eq!(created.to_bytes(), loaded.to_bytes());
        assert!(!stale.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn malformed_key_file_is_an_error() {
        let dir = temp_dir("badkey");
        let path = dir.join(KEY_FILE);
        std::fs::write(&path, [1u8; 7]).unwrap();
        assert!(load_or_create_key(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
