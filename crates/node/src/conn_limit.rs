//! Limits of what one remote node may hold at once on a protocol (connections, or syncs
//! served), so that one node, or one slow reader, cannot take every slot of a protocol's
//! shared limit.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::Notify;

/// At most `max` slots for each key at once.
pub struct PerNodeLimit<K: Eq + Hash + Clone> {
    max: usize,
    held: Arc<Mutex<HashMap<K, usize>>>,
    /// Told when a slot is given back.
    freed: Arc<Notify>,
}

/// A slot of a `PerNodeLimit`, given back when dropped.
pub struct PerNodeSlot<K: Eq + Hash + Clone> {
    key: K,
    held: Arc<Mutex<HashMap<K, usize>>>,
    freed: Arc<Notify>,
}

impl<K: Eq + Hash + Clone> PerNodeLimit<K> {
    pub fn new(max: usize) -> Self {
        Self {
            max,
            held: Arc::new(Mutex::new(HashMap::new())),
            freed: Arc::new(Notify::new()),
        }
    }

    /// A slot for `key`, once `key` holds fewer than `max`. What waits here is bounded by
    /// the caller, by a limit on its connections.
    pub async fn acquire(&self, key: &K) -> PerNodeSlot<K> {
        loop {
            // Listen before looking, so that a slot given back in between is not missed.
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if let Some(slot) = self.try_acquire(key) {
                return slot;
            }
            freed.await;
        }
    }

    /// A slot for `key`, or `None` if `key` holds `max` already.
    pub fn try_acquire(&self, key: &K) -> Option<PerNodeSlot<K>> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let count = held.entry(key.clone()).or_insert(0);
        if *count >= self.max {
            return None;
        }
        *count += 1;
        Some(PerNodeSlot {
            key: key.clone(),
            held: self.held.clone(),
            freed: self.freed.clone(),
        })
    }
}

impl<K: Eq + Hash + Clone> Drop for PerNodeSlot<K> {
    fn drop(&mut self) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = held.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.key);
            }
        }
        drop(held);
        self.freed.notify_waiters();
    }
}

/// Blob connections served at the same time.
const BLOBS_MAX_CONNECTIONS: usize = 32;
/// Blob connections of one remote node served at the same time: a node of this app opens
/// one for each download and runs up to four automatic and four requested downloads at
/// once (`MAX_CONCURRENT_TRANSFERS` of each class in `api::blobs`).
const BLOBS_MAX_CONNECTIONS_PER_NODE: usize = 8;

/// The iroh-blobs protocol, serving any blob by its hash as intended, with at most
/// `BLOBS_MAX_CONNECTIONS` connections at once and `BLOBS_MAX_CONNECTIONS_PER_NODE` of
/// one remote node: one node cannot take the device's upload for itself, and many can
/// not open connections without bound.
#[derive(Clone)]
pub struct LimitedBlobs {
    inner: iroh_blobs::BlobsProtocol,
    connections: Arc<tokio::sync::Semaphore>,
    node_connections: Arc<PerNodeLimit<iroh::EndpointId>>,
}

impl std::fmt::Debug for LimitedBlobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LimitedBlobs").finish_non_exhaustive()
    }
}

impl LimitedBlobs {
    pub fn new(inner: iroh_blobs::BlobsProtocol) -> Self {
        Self {
            inner,
            connections: Arc::new(tokio::sync::Semaphore::new(BLOBS_MAX_CONNECTIONS)),
            node_connections: Arc::new(PerNodeLimit::new(BLOBS_MAX_CONNECTIONS_PER_NODE)),
        }
    }
}

impl iroh::protocol::ProtocolHandler for LimitedBlobs {
    async fn accept(
        &self,
        conn: iroh::endpoint::Connection,
    ) -> Result<(), iroh::protocol::AcceptError> {
        let busy = |what: &str| {
            iroh::protocol::AcceptError::from_err(std::io::Error::other(format!(
                "blob connection limit{what} reached"
            )))
        };
        let Some(_node_slot) = self.node_connections.try_acquire(&conn.remote_id()) else {
            conn.close(1u32.into(), b"busy");
            return Err(busy(" of the node"));
        };
        let Ok(_permit) = self.connections.clone().try_acquire_owned() else {
            conn.close(1u32.into(), b"busy");
            return Err(busy(""));
        };
        // Serves the connection until it closes.
        self.inner.accept(conn).await
    }

    async fn shutdown(&self) {
        self.inner.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_key_holds_at_most_max_slots_until_one_is_dropped() {
        let limit = PerNodeLimit::new(2);
        let first = limit.try_acquire(&"a").unwrap();
        let _second = limit.try_acquire(&"a").unwrap();
        assert!(limit.try_acquire(&"a").is_none());
        // Another key has slots of its own.
        let other = limit.try_acquire(&"b").unwrap();
        drop(first);
        let _third = limit.try_acquire(&"a").unwrap();
        drop(other);
        // A key that holds nothing is forgotten.
        assert!(!limit.held.lock().unwrap().contains_key(&"b"));
    }

    #[tokio::test]
    async fn a_slot_is_waited_for_until_one_is_given_back() {
        let limit = Arc::new(PerNodeLimit::new(1));
        let first = limit.try_acquire(&"a").unwrap();
        let waiting = tokio::spawn({
            let limit = limit.clone();
            async move { limit.acquire(&"a").await }
        });
        // Another key does not wait.
        let _other = limit.acquire(&"b").await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        drop(first);
        let _second = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();
        assert!(limit.try_acquire(&"a").is_none());
    }

    /// A remote node gets `BLOBS_MAX_CONNECTIONS_PER_NODE` blob connections at once, and
    /// another once one of them closes.
    #[tokio::test]
    async fn a_node_gets_a_limited_number_of_blob_connections() {
        use iroh::endpoint::presets;
        use iroh::protocol::Router;
        use iroh::{Endpoint, EndpointAddr};
        use iroh_blobs::get::request::get_verified_size;
        use iroh_blobs::store::mem::MemStore;
        use std::net::{Ipv4Addr, SocketAddr};
        use std::time::Duration;

        let store = MemStore::new();
        let hash = store.add_bytes(vec![7u8; 1000]).await.unwrap().hash;
        let bind = || async {
            Endpoint::builder(presets::Minimal)
                .relay_mode(iroh::RelayMode::Disabled)
                .bind()
                .await
                .unwrap()
        };
        let provider = bind().await;
        let _router = Router::builder(provider.clone())
            .accept(
                iroh_blobs::ALPN,
                LimitedBlobs::new(iroh_blobs::BlobsProtocol::new(&store, None)),
            )
            .spawn();
        let port = provider
            .bound_sockets()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .unwrap()
            .port();
        let addr = EndpointAddr::new(provider.id())
            .with_ip_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let fetcher = bind().await;
        let served = |conn: iroh::endpoint::Connection| async move {
            tokio::time::timeout(Duration::from_secs(10), get_verified_size(&conn, &hash))
                .await
                .is_ok_and(|size| size.is_ok_and(|(size, _)| size == 1000))
        };

        let mut open = Vec::new();
        for _ in 0..BLOBS_MAX_CONNECTIONS_PER_NODE {
            let conn = fetcher
                .connect(addr.clone(), iroh_blobs::ALPN)
                .await
                .unwrap();
            assert!(served(conn.clone()).await);
            open.push(conn);
        }
        let refused = fetcher
            .connect(addr.clone(), iroh_blobs::ALPN)
            .await
            .unwrap();
        assert!(!served(refused).await);
        // Another node is served meanwhile.
        let other = bind().await;
        let conn = other.connect(addr.clone(), iroh_blobs::ALPN).await.unwrap();
        assert!(served(conn).await);

        open.pop().unwrap().close(0u32.into(), b"done");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let conn = fetcher
                .connect(addr.clone(), iroh_blobs::ALPN)
                .await
                .unwrap();
            if served(conn).await {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "no slot given back");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
