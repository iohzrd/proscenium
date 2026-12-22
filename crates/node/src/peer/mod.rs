mod client;
mod follow_protocol;
mod linking;
mod list_sharing;

pub use client::{fetch_remote_list, query_identity, send_follow_request};

use crate::conn_limit::PerNodeLimit;
use crate::constants::{
    PEER_ACCEPT_STREAM_TIMEOUT, PEER_CLOSE_WAIT, PEER_MAX_CONNECTIONS,
    PEER_MAX_CONNECTIONS_PER_NODE, PEER_MAX_DEVICE_SYNC_REQUEST_BYTES,
    PEER_MAX_FOLLOW_REQUEST_BYTES, PEER_MAX_LINK_REQUEST_BYTES, PEER_MAX_PUSH_BYTES,
    PEER_MAX_SMALL_REQUEST_BYTES, PEER_MAX_SYNC_REQUEST_BYTES, PEER_REQUEST_READ_TIMEOUT,
    PEER_RESPONSE_WRITE_TIMEOUT, SYNC_SERVE_TIMEOUT, SYNC_SERVER_CONCURRENCY,
    SYNC_SERVER_CONCURRENCY_PER_NODE,
};
use crate::error::AppError;
use crate::framing::{wait_closed, write_all_timeout};
use crate::gossip::GossipService;
use crate::host::Host;
use crate::stage::StageActorHandle;
use crate::state::SharedIdentity;
use crate::storage::{RemoteListKind, Storage};
use iroh::{
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler},
};
use linking::PendingLinkState;
use protocol::{IdentityResponse, PeerRequest, PeerResponse, Pubkey, Visibility, short_id};
use std::sync::Arc;
use tokio::sync::Semaphore;

/// Number of leading request bytes that identify the `PeerRequest` variant: its index,
/// a varint that fits in one byte.
const REQUEST_HEAD_LEN: usize = 1;
/// Bytes requested from the stream per read call while receiving a request.
const REQUEST_READ_CHUNK: usize = 16 * 1024;

fn reject(reason: &'static str) -> AcceptError {
    AcceptError::from_err(std::io::Error::other(reason))
}

/// Largest request body accepted for the `PeerRequest` variant whose encoding starts with
/// `head`. `None` if `head` does not start with the index of a variant.
///
/// The wire encoding starts an enum value with the index of its variant, in declaration
/// order; the `request_size_limit_selects_by_variant` test holds this table to it.
fn request_size_limit(head: &[u8]) -> Option<usize> {
    match head.first()? {
        0 => Some(PEER_MAX_SYNC_REQUEST_BYTES),
        1 => Some(PEER_MAX_PUSH_BYTES),
        2 => Some(PEER_MAX_FOLLOW_REQUEST_BYTES),
        3..=5 => Some(PEER_MAX_SMALL_REQUEST_BYTES),
        6 => Some(PEER_MAX_LINK_REQUEST_BYTES),
        7 => Some(PEER_MAX_DEVICE_SYNC_REQUEST_BYTES),
        _ => None,
    }
}

/// Read one request body until the remote finishes the stream.
///
/// The size limit depends on the request type, which is read from the first
/// `REQUEST_HEAD_LEN` bytes. At most one byte more than the limit is buffered.
async fn read_request(recv: &mut RecvStream) -> Result<Vec<u8>, AppError> {
    let mut body = Vec::new();
    let mut chunk = vec![0u8; REQUEST_READ_CHUNK];
    let mut limit: Option<usize> = None;
    loop {
        let cap = limit.unwrap_or(REQUEST_HEAD_LEN);
        let want = cap
            .saturating_add(1)
            .saturating_sub(body.len())
            .clamp(1, REQUEST_READ_CHUNK);
        let Some(buf) = chunk.get_mut(..want) else {
            return Err(AppError::Other("request buffer range out of bounds".into()));
        };
        let read = recv
            .read(buf)
            .await
            .map_err(|e| AppError::Other(format!("request read failed: {e}")))?;
        let Some(n) = read else {
            break;
        };
        let Some(data) = buf.get(..n) else {
            return Err(AppError::Other("request read length out of bounds".into()));
        };
        body.extend_from_slice(data);
        if limit.is_none() && body.len() >= REQUEST_HEAD_LEN {
            limit = Some(
                request_size_limit(&body)
                    .ok_or_else(|| AppError::Other("unknown request type".into()))?,
            );
        }
        if let Some(limit) = limit
            && body.len() > limit
        {
            return Err(AppError::Other(format!(
                "request exceeds {limit} bytes for its type"
            )));
        }
    }
    // A request shorter than the head was not checked inside the loop.
    let limit = match limit {
        Some(limit) => limit,
        None => request_size_limit(&body)
            .ok_or_else(|| AppError::Other("unknown request type".into()))?,
    };
    if body.len() > limit {
        return Err(AppError::Other(format!(
            "request exceeds {limit} bytes for its type"
        )));
    }
    Ok(body)
}

#[derive(Clone)]
pub struct PeerHandler {
    storage: Arc<Storage>,
    identity: SharedIdentity,
    gossip: GossipService,
    pending_link: PendingLinkState,
    host: Host,
    stage_handle: StageActorHandle,
    /// Connections handled at the same time (`PEER_MAX_CONNECTIONS`).
    connection_limit: Arc<Semaphore>,
    /// Connections of each remote node (`PEER_MAX_CONNECTIONS_PER_NODE`).
    node_connections: Arc<PerNodeLimit<Pubkey>>,
    /// Sync requests served at the same time (`SYNC_SERVER_CONCURRENCY`).
    sync_limit: Arc<Semaphore>,
    /// Syncs served to each remote node (`SYNC_SERVER_CONCURRENCY_PER_NODE`).
    node_syncs: Arc<PerNodeLimit<Pubkey>>,
}

impl PeerHandler {
    pub fn new(
        storage: Arc<Storage>,
        identity: SharedIdentity,
        gossip: GossipService,
        host: Host,
        stage_handle: StageActorHandle,
    ) -> Self {
        Self {
            storage,
            identity,
            gossip,
            pending_link: Arc::new(tokio::sync::Mutex::new(None)),
            host,
            stage_handle,
            connection_limit: Arc::new(Semaphore::new(PEER_MAX_CONNECTIONS)),
            node_connections: Arc::new(PerNodeLimit::new(PEER_MAX_CONNECTIONS_PER_NODE)),
            sync_limit: Arc::new(Semaphore::new(SYNC_SERVER_CONCURRENCY)),
            node_syncs: Arc::new(PerNodeLimit::new(SYNC_SERVER_CONCURRENCY_PER_NODE)),
        }
    }

    /// Build the signed `IdentityResponse` for this node.
    async fn identity_response(&self) -> Result<IdentityResponse, AppError> {
        crate::announcement::build_own_identity_response(&self.storage, &self.identity).await
    }

    /// Serialize `response`, write it to `send`, finish the stream and wait for the
    /// remote to close the connection. Each step has a timeout.
    async fn respond<T: serde::Serialize>(
        mut send: SendStream,
        conn: &Connection,
        response: &T,
    ) -> Result<(), AcceptError> {
        let bytes = protocol::to_wire(response).map_err(AcceptError::from_err)?;
        write_all_timeout(&mut send, &bytes, PEER_RESPONSE_WRITE_TIMEOUT)
            .await
            .map_err(AcceptError::from_err)?;
        wait_closed(conn, PEER_CLOSE_WAIT).await;
        Ok(())
    }

    /// Answer an `IdentityRequest` with the signed device list, and with the profile only
    /// if it is Public or `may_see_profile` allows the requester `remote_node_id`.
    async fn handle_identity_request(
        &self,
        remote_node_id: &Pubkey,
        send: SendStream,
        conn: &Connection,
    ) -> Result<(), AcceptError> {
        let mut identity = self
            .identity_response()
            .await
            .map_err(AcceptError::from_err)?;
        if let Some(profile) = &identity.profile
            && profile.visibility != Visibility::Public
            && !self
                .may_see_profile(remote_node_id, profile.visibility)
                .await?
        {
            identity.profile = None;
        }
        Self::respond(send, conn, &PeerResponse::Identity(identity)).await
    }

    /// True if the NodeId `remote_node_id` may read a profile with `visibility`: another
    /// device of the local user, or the device of an approved follower (Listed) or of a
    /// mutual (Private) that is not blocked.
    async fn may_see_profile(
        &self,
        remote_node_id: &Pubkey,
        visibility: Visibility,
    ) -> Result<bool, AcceptError> {
        if self
            .storage
            .is_other_device(remote_node_id)
            .await
            .map_err(AcceptError::from_err)?
        {
            return Ok(true);
        }
        let Some(remote_pubkey) = self
            .storage
            .try_get_master_pubkey_for_transport(remote_node_id)
            .await
            .map_err(AcceptError::from_err)?
        else {
            return Ok(false);
        };
        if self
            .storage
            .is_blocked(&remote_pubkey)
            .await
            .map_err(AcceptError::from_err)?
        {
            return Ok(false);
        }
        let my_pubkey = self.identity.read().await.master_pubkey.clone();
        match visibility {
            Visibility::Private => self.storage.is_mutual(&my_pubkey, &remote_pubkey).await,
            _ => self.storage.is_approved_follower(&remote_pubkey).await,
        }
        .map_err(AcceptError::from_err)
    }
}

impl std::fmt::Debug for PeerHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let master_pubkey = self
            .identity
            .try_read()
            .map(|id| id.master_pubkey.to_string())
            .unwrap_or_default();
        f.debug_struct("PeerHandler")
            .field("master_pubkey", &master_pubkey)
            .finish_non_exhaustive()
    }
}

impl ProtocolHandler for PeerHandler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let remote = conn.remote_id();
        let remote_node_id = Pubkey::from(remote);

        let Some(_node_slot) = self.node_connections.try_acquire(&remote_node_id) else {
            conn.close(1u32.into(), b"busy");
            return Err(reject("connection limit of the node reached"));
        };
        let Ok(_connection_permit) = self.connection_limit.clone().try_acquire_owned() else {
            conn.close(1u32.into(), b"busy");
            return Err(reject("connection limit reached"));
        };

        let mapped = self
            .storage
            .try_get_master_pubkey_for_transport(&remote_node_id)
            .await
            .map_err(AcceptError::from_err)?;
        let my_pubkey = self.identity.read().await.master_pubkey.clone();
        // A device of a known user is reachable: pushes to them need not wait.
        if let Some(master) = &mapped {
            self.gossip.contacted_by(master);
        }

        // Reject a blocked user.
        let remote_pubkey = mapped.unwrap_or_else(|| remote_node_id.clone());
        if self
            .storage
            .is_blocked(&remote_pubkey)
            .await
            .map_err(AcceptError::from_err)?
        {
            log::warn!("[peer] rejecting blocked peer {}", short_id(&remote_pubkey));
            return Err(reject("blocked"));
        }

        let (send, mut recv) = tokio::time::timeout(PEER_ACCEPT_STREAM_TIMEOUT, conn.accept_bi())
            .await
            .map_err(|_| reject("no request stream opened in time"))??;

        let req_bytes = tokio::time::timeout(PEER_REQUEST_READ_TIMEOUT, read_request(&mut recv))
            .await
            .map_err(|_| reject("request not received in time"))?
            .map_err(AcceptError::from_err)?;
        let req: PeerRequest = protocol::from_wire(&req_bytes).map_err(AcceptError::from_err)?;
        drop(req_bytes);

        log::info!(
            "[peer] {} from {}",
            match &req {
                PeerRequest::Sync(_) => "sync",
                PeerRequest::Push(_) => "push",
                PeerRequest::FollowRequest(_) => "follow-request",
                PeerRequest::IdentityRequest => "identity-request",
                PeerRequest::FollowsListRequest => "follows-list",
                PeerRequest::FollowersListRequest => "followers-list",
                PeerRequest::LinkRequest { .. } => "link-request",
                PeerRequest::DeviceSyncRequest { .. } => "device-sync",
            },
            short_id(&remote_node_id)
        );

        match req {
            PeerRequest::Sync(sync_req) => {
                // A node's next sync waits for its last one, which a client may start
                // while another is still being served or closed.
                let Ok(_node_sync) = tokio::time::timeout(
                    SYNC_SERVE_TIMEOUT,
                    self.node_syncs.acquire(&remote_node_id),
                )
                .await
                else {
                    conn.close(1u32.into(), b"busy");
                    return Err(reject("sync limit of the node reached"));
                };
                let Ok(_sync_permit) = self.sync_limit.clone().try_acquire_owned() else {
                    conn.close(1u32.into(), b"busy");
                    return Err(reject("sync limit reached"));
                };
                let served = tokio::time::timeout(
                    SYNC_SERVE_TIMEOUT,
                    crate::sync::handle_sync(
                        &self.storage,
                        &self.identity,
                        &remote_node_id,
                        &conn,
                        send,
                        sync_req,
                        &self.stage_handle,
                    ),
                )
                .await;
                served.unwrap_or_else(|_| {
                    conn.close(1u32.into(), b"sync timed out");
                    Err(reject("sync not completed in time"))
                })
            }
            PeerRequest::Push(push_msg) => {
                crate::push::handle_push(
                    &self.storage,
                    &my_pubkey,
                    &remote_node_id,
                    &self.host,
                    send,
                    *push_msg,
                    &conn,
                )
                .await
            }
            PeerRequest::FollowRequest(follow_req) => {
                self.handle_follow_request(&remote_node_id, send, *follow_req, &conn)
                    .await
            }
            PeerRequest::IdentityRequest => {
                self.handle_identity_request(&remote_node_id, send, &conn)
                    .await
            }
            PeerRequest::FollowsListRequest => {
                self.handle_list_request(
                    RemoteListKind::Follows,
                    &my_pubkey,
                    &remote_node_id,
                    send,
                    &conn,
                )
                .await
            }
            PeerRequest::FollowersListRequest => {
                self.handle_list_request(
                    RemoteListKind::Followers,
                    &my_pubkey,
                    &remote_node_id,
                    send,
                    &conn,
                )
                .await
            }
            PeerRequest::LinkRequest {
                secret,
                node_id,
                device_name,
            } => {
                self.handle_link_request(send, secret, &node_id, &device_name, &conn)
                    .await
            }
            PeerRequest::DeviceSyncRequest { announcement } => {
                crate::device_sync::handle_device_sync(
                    &self.storage,
                    &self.identity,
                    &self.gossip,
                    &self.host,
                    &conn,
                    send,
                    &announcement,
                )
                .await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::test_util::*;
    use protocol::{SyncRequest, post_ids_digest};

    /// The largest device list that passes `verify_linked_devices_announcement`.
    fn largest_announcement() -> protocol::LinkedDevicesAnnouncement {
        use protocol::{DeviceEntry, MAX_DEVICE_NAME_LEN, MAX_LINKED_DEVICES};
        protocol::LinkedDevicesAnnouncement {
            master_pubkey: seeded_pk(1),
            devices: (0..MAX_LINKED_DEVICES)
                .map(|_| DeviceEntry {
                    node_id: seeded_pk(2),
                    device_name: "n".repeat(MAX_DEVICE_NAME_LEN),
                    added_at: u64::MAX,
                })
                .collect(),
            removed: vec![seeded_pk(4); protocol::MAX_REMOVED_DEVICES],
            version: u64::MAX,
            signature: Signature::from([0xcc; 64]),
        }
    }

    /// One request of every variant, the Sync and DeviceSync ones of the largest size.
    fn one_of_each_request() -> Vec<PeerRequest> {
        let identity = protocol::IdentityResponse {
            announcement: largest_announcement(),
            profile: None,
        };
        vec![
            PeerRequest::Sync(SyncRequest {
                author: seeded_pk(1),
                post_count: u64::MAX,
                interaction_count: u64::MAX,
                newest_timestamp: u64::MAX,
                newest_interaction_timestamp: u64::MAX,
                post_ids_digest: post_ids_digest(&mut []),
                tombstone_count: u64::MAX,
                since: u64::MAX,
                announcement: Some(largest_announcement()),
            }),
            PeerRequest::Push(Box::new(protocol::PushMessage {
                author: seeded_pk(1),
                posts: vec![],
                interactions: vec![],
                profile: None,
                announcement: None,
                tombstones: vec![],
                stage: None,
                stage_ended: None,
            })),
            PeerRequest::FollowRequest(Box::new(protocol::FollowRequest {
                requester: seeded_pk(1),
                target: seeded_pk(2),
                timestamp: u64::MAX,
                signature: Signature::from([0xcc; 64]),
                identity,
            })),
            PeerRequest::IdentityRequest,
            PeerRequest::FollowsListRequest,
            PeerRequest::FollowersListRequest,
            PeerRequest::LinkRequest {
                secret: "s".repeat(43),
                node_id: seeded_pk(1),
                device_name: "n".repeat(protocol::MAX_DEVICE_NAME_LEN),
            },
            PeerRequest::DeviceSyncRequest {
                announcement: largest_announcement(),
            },
        ]
    }

    #[test]
    fn request_size_limit_selects_by_variant() {
        for request in one_of_each_request() {
            let expected = match &request {
                PeerRequest::Sync(_) => PEER_MAX_SYNC_REQUEST_BYTES,
                PeerRequest::Push(_) => PEER_MAX_PUSH_BYTES,
                PeerRequest::FollowRequest(_) => PEER_MAX_FOLLOW_REQUEST_BYTES,
                PeerRequest::IdentityRequest
                | PeerRequest::FollowsListRequest
                | PeerRequest::FollowersListRequest => PEER_MAX_SMALL_REQUEST_BYTES,
                PeerRequest::LinkRequest { .. } => PEER_MAX_LINK_REQUEST_BYTES,
                PeerRequest::DeviceSyncRequest { .. } => PEER_MAX_DEVICE_SYNC_REQUEST_BYTES,
            };
            let bytes = protocol::to_wire(&request).unwrap();
            assert_eq!(request_size_limit(&bytes), Some(expected), "{request:?}");
            assert!(
                bytes.len() <= expected,
                "{request:?}: {} bytes",
                bytes.len()
            );
        }
    }

    #[test]
    fn request_size_limit_rejects_unknown_heads() {
        assert_eq!(request_size_limit(b""), None);
        assert_eq!(request_size_limit(&[8]), None);
        assert_eq!(request_size_limit(&[0x80, 0x01]), None);
    }
}
