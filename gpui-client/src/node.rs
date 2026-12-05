use futures_lite::future::Boxed;
use gpui_kit::{App, Global};
use proscenium_core::AppState;
use proscenium_core::error::{AppError, CmdResult};
use proscenium_core::host::{AppEvent, ConfirmRequest, Frontend};
use std::future::Future;
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};

/// A request from the node to the UI, delivered to the window's event loop.
pub enum UiMessage {
    Event(AppEvent),
    Confirm(ConfirmRequest, oneshot::Sender<bool>),
    Restart,
}

/// The node's `Frontend`: forwards every request to the UI thread over a channel.
pub struct GpuiFrontend(pub mpsc::UnboundedSender<UiMessage>);

impl Frontend for GpuiFrontend {
    fn emit(&self, event: AppEvent) {
        let _ = self.0.send(UiMessage::Event(event));
    }

    /// Ask the window for a yes/no answer. Without a window to ask, the answer is no.
    fn confirm(&self, request: ConfirmRequest) -> Boxed<bool> {
        let (tx, rx) = oneshot::channel();
        if self.0.send(UiMessage::Confirm(request, tx)).is_err() {
            return Box::pin(async { false });
        }
        Box::pin(async move { rx.await.unwrap_or(false) })
    }

    fn request_restart(&self) {
        let _ = self.0.send(UiMessage::Restart);
    }
}

/// The running node and the Tokio runtime it lives on, available to every view as a
/// GPUI global.
///
/// GPUI runs its own executors, so node operations run on the Tokio runtime and the UI
/// awaits their `JoinHandle`s, which do not depend on the executor that polls them.
#[derive(Clone)]
pub struct Node {
    state: Arc<AppState>,
    runtime: Handle,
    pubkey: String,
}

impl Global for Node {}

impl Node {
    pub fn new(state: Arc<AppState>, runtime: Handle, pubkey: String) -> Self {
        Self {
            state,
            runtime,
            pubkey,
        }
    }

    pub fn global(cx: &App) -> Self {
        cx.global::<Self>().clone()
    }

    /// The local user's master pubkey.
    pub fn pubkey(&self) -> &str {
        &self.pubkey
    }

    /// Start `op` on the node's runtime and return a future for its result that any
    /// executor can poll.
    pub fn call<T, F, Fut>(&self, op: F) -> impl Future<Output = CmdResult<T>> + use<T, F, Fut>
    where
        F: FnOnce(Arc<AppState>) -> Fut,
        Fut: Future<Output = CmdResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        let task = self.runtime.spawn(op(self.state.clone()));
        async move {
            task.await
                .map_err(|e| AppError::Other(format!("node task failed: {e}")))?
        }
    }

    /// Stop the node, blocking the calling thread until it has shut down.
    pub fn shutdown_blocking(&self) {
        self.runtime
            .block_on(proscenium_core::shutdown(&self.state));
    }
}
