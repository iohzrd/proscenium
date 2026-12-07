use protocol::{Id, Pubkey, short_id};
mod initiator;
mod responder;
mod session;
mod state;
mod termination;

use crate::dm::DmHandler;
use crate::host::{AppEvent, Host};
use crate::storage::Storage;
use crate::types::{CallEvent, CallState};
use iroh::Endpoint;
use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use state::{ActiveCall, CONNECT_TIMEOUT, CallPhase};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct CallHandler {
    pub(crate) storage: Arc<Storage>,
    pub(crate) endpoint: Endpoint,
    pub(crate) dm: DmHandler,
    host: Host,
    pub(crate) active_call: Arc<Mutex<Option<ActiveCall>>>,
}

impl CallHandler {
    pub fn new(storage: Arc<Storage>, endpoint: Endpoint, dm: DmHandler, host: Host) -> Self {
        Self {
            storage,
            endpoint,
            dm,
            host,
            active_call: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn emit_call_event(&self, call_id: &Id, peer_pubkey: &Pubkey, state: CallState) {
        self.host.emit(AppEvent::CallState(CallEvent {
            call_id: call_id.clone(),
            peer_pubkey: peer_pubkey.clone(),
            state,
        }));
    }
}

impl std::fmt::Debug for CallHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallHandler").finish_non_exhaustive()
    }
}

fn reject(reason: &'static str) -> AcceptError {
    AcceptError::from_err(std::io::Error::other(reason))
}

impl ProtocolHandler for CallHandler {
    /// Accept the caller's audio connection for a call the local user answered.
    ///
    /// The connection is served only if the remote NodeId, which QUIC authenticates, is
    /// the device that sent the offer of the active call, and the call is incoming and
    /// in phase `Connecting` (`accept_call` was invoked). The caller's stream becomes
    /// visible with its first audio frame, which the session then reads.
    ///
    /// Microphone capture starts after these checks.
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let remote_node_id = Pubkey::from(conn.remote_id());
        log::info!(
            "[call] incoming audio connection from {}",
            short_id(&remote_node_id)
        );

        // The call's device is the NodeId that delivered the offer, authenticated by QUIC
        // and listed in the caller's signed device list; no stored NodeId mapping is
        // needed, so a caller without a conversation is served too.
        let call_id = {
            let lock = self.active_call.lock().await;
            match lock.as_ref() {
                Some(call)
                    if call.peer_device == Some(conn.remote_id())
                        && !call.outgoing
                        && call.phase == CallPhase::Connecting =>
                {
                    call.call_id.clone()
                }
                _ => {
                    log::warn!(
                        "[call] rejecting unexpected audio connection from {}",
                        short_id(&remote_node_id)
                    );
                    conn.close(1u32.into(), b"no accepted call");
                    return Err(reject("no accepted call with this peer"));
                }
            }
        };

        let Ok(Ok((send, recv))) = tokio::time::timeout(CONNECT_TIMEOUT, conn.accept_bi()).await
        else {
            conn.close(1u32.into(), b"no stream");
            return Err(reject("audio stream was not opened"));
        };

        // The call can end, or another connection can take it, while the stream opens.
        let activated = {
            let mut lock = self.active_call.lock().await;
            match lock.as_mut() {
                Some(call) if call.call_id == call_id && call.phase == CallPhase::Connecting => {
                    call.enter_phase(CallPhase::Active);
                    true
                }
                _ => false,
            }
        };
        if !activated {
            conn.close(1u32.into(), b"call ended");
            return Err(reject("call ended before the audio stream opened"));
        }

        log::info!(
            "[call] accepting audio stream for call {}",
            short_id(&call_id)
        );
        self.run_audio_session(conn, send, recv, &call_id).await;
        Ok(())
    }
}
