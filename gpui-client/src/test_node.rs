//! A real node, in a temporary directory, for headless tests of views that call it.

use crate::node::{GpuiFrontend, Node, UiMessage};
use gpui_kit::TestAppContext;
use proscenium_core::AppState;
use proscenium_core::error::CmdResult;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::UnboundedReceiver;

/// How long `wait_until` waits for the node before failing the test.
const WAIT_LIMIT: Duration = Duration::from_secs(30);

pub struct TestNode {
    node: Node,
    runtime: Runtime,
    _events: UnboundedReceiver<UiMessage>,
    _dir: tempfile::TempDir,
}

impl TestNode {
    /// Start a node with a new identity and make it the app's `Node`. The test executor
    /// may then wait for work that finishes on the node's runtime.
    pub fn start(cx: &mut TestAppContext) -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, events) = tokio::sync::mpsc::unbounded_channel();
        let state = runtime
            .block_on(proscenium_core::start(
                dir.path().to_path_buf(),
                Arc::new(GpuiFrontend(tx)),
            ))
            .expect("start the node");
        let pubkey = runtime
            .block_on(proscenium_core::api::get_pubkey(&state))
            .expect("pubkey");
        let node = Node::new(state, runtime.handle().clone(), pubkey);
        cx.update(|cx| cx.set_global(node.clone()));
        cx.executor().allow_parking();
        Self {
            node,
            runtime,
            _events: events,
            _dir: dir,
        }
    }

    pub fn pubkey(&self) -> String {
        self.node.pubkey().to_string()
    }

    /// Run `op` on the node and wait for its result.
    pub fn run<T, F, Fut>(&self, op: F) -> T
    where
        F: FnOnce(Arc<AppState>) -> Fut,
        Fut: Future<Output = CmdResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        self.runtime
            .block_on(self.node.call(op))
            .expect("node operation")
    }
}

impl Drop for TestNode {
    fn drop(&mut self) {
        self.node.shutdown_blocking();
    }
}

/// Run the app's tasks until `done` holds, letting the node's runtime make progress in
/// between. Fails the test after `WAIT_LIMIT`.
pub fn wait_until(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(
            start.elapsed() < WAIT_LIMIT,
            "timed out waiting for the node"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
