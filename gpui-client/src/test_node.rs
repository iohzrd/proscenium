//! A real node, in a temporary directory, for headless tests of views that call it.

use crate::node::{GpuiFrontend, Node, UiMessage};
use gpui_kit::TestAppContext;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::{EndpointAddr, TransportAddr};
use proscenium_core::AppState;
use proscenium_core::api::{self, FollowOutcome};
use proscenium_core::error::CmdResult;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// How long `wait_until` waits for the node before failing the test.
const WAIT_LIMIT: Duration = Duration::from_secs(30);

pub struct TestNode {
    node: Node,
    runtime: Runtime,
    events: Option<UnboundedReceiver<UiMessage>>,
    /// The sending end of `events`, as the node's frontend holds it.
    sender: UnboundedSender<UiMessage>,
    _dir: tempfile::TempDir,
}

impl TestNode {
    /// Start a node with a new identity that accepted the terms and make it the app's
    /// `Node`. The test executor may then wait for work that finishes on the node's
    /// runtime.
    pub fn start(cx: &mut TestAppContext) -> Self {
        let this = Self::start_peer();
        this.run(|state| async move {
            api::accept_terms(&state, crate::legal::terms_version().to_string()).await
        });
        cx.update(|cx| cx.set_global(this.node.clone()));
        cx.executor().allow_parking();
        this
    }

    /// Start a node with a new identity that the app does not use: another user.
    pub fn start_peer() -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, events) = tokio::sync::mpsc::unbounded_channel();
        let state = runtime
            .block_on(proscenium_core::start(
                dir.path().to_path_buf(),
                Arc::new(GpuiFrontend(tx.clone())),
            ))
            .expect("start the node");
        let pubkey = runtime
            .block_on(proscenium_core::api::get_pubkey(&state))
            .expect("pubkey");
        Self {
            node: Node::new(state, runtime.handle().clone(), pubkey),
            runtime,
            events: Some(events),
            sender: tx,
            _dir: dir,
        }
    }

    pub fn pubkey(&self) -> String {
        self.node.pubkey().to_string()
    }

    /// The node's events and requests to the UI, for an `AppView`. Panics when taken twice.
    pub fn take_events(&mut self) -> UnboundedReceiver<UiMessage> {
        self.events.take().expect("events not yet taken")
    }

    /// Deliver `event` to the app as if the node had emitted it, for views of states that
    /// tests do not create, such as calls and stages, which open audio devices.
    pub fn emit(&self, event: proscenium_core::host::AppEvent) {
        self.sender
            .send(UiMessage::Event(event))
            .expect("the app receives events");
    }

    /// Publish a public profile named `name`.
    pub fn set_profile(&self, name: &str) {
        let name = name.to_string();
        self.run(move |state| async move {
            api::save_my_profile(&state, name, String::new(), None, None, "public".into()).await
        });
    }

    /// The node ID of the node's device.
    pub fn node_id(&self) -> String {
        loopback_addr(self).id.to_string()
    }

    /// Tell each of the two nodes the other's loopback address, so that they reach each
    /// other without relays or address lookup services.
    pub fn introduce(&self, other: &TestNode) {
        for (from, to) in [(self, other), (other, self)] {
            let addr = loopback_addr(to);
            from.run(move |state| async move {
                let lookup = MemoryLookup::new();
                lookup.add_endpoint_info(addr);
                state
                    .endpoint()
                    .address_lookup()
                    .map_err(|e| e.to_string())?
                    .add(lookup);
                Ok(())
            });
        }
    }

    /// Introduce the two nodes, then make each follow the other. Both need a public
    /// profile first; otherwise following waits for approval.
    pub fn befriend(&self, other: &TestNode) {
        self.introduce(other);
        for (from, to) in [(self, other), (other, self)] {
            let (node_id, pubkey) = (loopback_addr(to).id.to_string(), to.pubkey());
            let outcome = from.run(move |state| async move {
                api::follow_user(&state, node_id, Some(pubkey)).await
            });
            assert!(matches!(outcome, FollowOutcome::Followed));
        }
    }

    /// Start `op` on the node; `finish` waits for its result.
    pub fn begin<T, F, Fut>(&self, op: F) -> impl Future<Output = CmdResult<T>> + use<T, F, Fut>
    where
        F: FnOnce(Arc<AppState>) -> Fut,
        Fut: Future<Output = CmdResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        self.node.call(op)
    }

    /// Wait for an operation started with `begin`.
    pub fn finish<T>(&self, operation: impl Future<Output = CmdResult<T>>) -> CmdResult<T> {
        self.runtime.block_on(operation)
    }

    /// Answer yes to each of the node's questions, as a user would; for a node that no
    /// window shows.
    pub fn accept_questions(&mut self) {
        let mut events = self.take_events();
        std::thread::spawn(move || {
            while let Some(message) = events.blocking_recv() {
                if let UiMessage::Confirm(_, reply) = message {
                    let _ = reply.send(true);
                }
            }
        });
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

/// The node's endpoint at the loopback addresses of its sockets.
fn loopback_addr(node: &TestNode) -> EndpointAddr {
    let endpoint = node.run(|state| async move { Ok(state.endpoint()) });
    let addrs = endpoint.bound_sockets().into_iter().map(|socket| {
        let ip = match socket {
            SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        };
        TransportAddr::Ip(SocketAddr::new(ip, socket.port()))
    });
    EndpointAddr {
        id: endpoint.id(),
        addrs: addrs.collect(),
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

/// Write a 3x2 black PNG named `dot.png` into `dir` and return its path.
pub fn png_file(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("dot.png");
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 3, 2);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .expect("PNG header")
        .write_image_data(&[0; 18])
        .expect("PNG data");
    std::fs::write(&path, png).expect("write the PNG");
    path
}
