# proscenium-gpui

A desktop test client for the Proscenium node, built on [GPUI](https://www.gpui.rs) through
[gpui-kit](https://gpui-kit.com) 0.12 (GPUI `gpui-pre` 0.3.15 and gpui-component). It exists
to judge whether GPUI can replace the Tauri webview. It is not a product: it covers the
home feed, the post composer and direct messages, and nothing else.

The crate is outside the Cargo workspace (like `server/`) and has its own lockfile, so the
GPUI dependency tree does not reach the Tauri app.

## Run

```sh
cd gpui-client
cargo run
```

The node's data lives in `$PROSCENIUM_DATA_DIR`, or else in `com.proscenium.gpui` under
the platform data directory, so the client never shares an identity with the Tauri app.

### Demo peer

An empty identity shows an empty feed. `examples/demo_peer.rs` fills one: with the client
closed, it opens the client's node headless, makes it follow a second node ("Bea Demo"),
and has that node publish 72 posts (images, mentions, a 14 MB image, a video, long and
non-Latin text) and send 60 direct messages. It then keeps the peer online to serve its
images and answer every direct message with `echo: ...`.

```sh
cargo run --example demo_peer -- /tmp/gpui-client /tmp/gpui-peer   # wait for "ready"
PROSCENIUM_DATA_DIR=/tmp/gpui-client cargo run                    # in another terminal
```

### Checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The composer tests run real GPUI windows on gpui-kit's headless test platform
(`test-support`), with simulated keystrokes, so they need no display.

## How it is built

- `node.rs`: the node runs on its own Tokio runtime. GPUI has its own executors, so views
  start node operations on that runtime and await the `JoinHandle`, which any executor can
  poll. `GpuiFrontend` implements `proscenium_core::host::Frontend` by sending events,
  confirmations and restart requests over a channel that the window's task drains.
- `app.rs`: navigation, the node event loop, confirmations (`Window::prompt`) and restart
  (`App::restart`). `main.rs` blocks in `on_app_quit` until the node has shut down, because
  GPUI gives quit handlers only 200 ms.
- `feed.rs` / `post.rs`: a variable-height virtual list (`ListState`), newest first, that
  loads the next page as the end comes into view and inserts new posts at the top with
  `splice`. Mentions become `@Name` with `StyledText` highlights. Images are decoded from
  blob bytes into `gpui::Image`.
- `composer.rs`: a `Textarea` that submits on Enter (Shift+Enter adds a line), with a
  mention list drawn with `deferred`. Capture-phase action handlers give the arrow keys,
  Enter and Escape to the list while it is open.
- `messages.rs`: conversations beside a thread in gpui-component's `MessageScroller` (tail
  following, prepending older pages) with `Bubble`s.
- `cache.rs`: profiles and decoded images shared by all views.

## Findings

Verified on Linux (GNOME, X11 through XWayland; native Wayland not yet tried) with
screenshots of the running client fed by the demo peer, and with the headless tests.

What works well:

- **Driving the core.** No glue beyond `node.rs`: every operation is an `api::*` call, and
  events, confirmations, restart and shutdown map directly onto GPUI.
- **Feed and images.** A virtual list with mixed row heights, pagination, scrollbar,
  avatars, PNG/JPEG/GIF images fetched from a peer, the "Load" button for images above the
  10 MB automatic limit, wrapped long text, right-to-left text.
- **Text input.** Typing, the mention list, arrow keys, Enter, Escape and Shift+Enter all
  pass headless tests, as does IME composition through GPUI's input-handler protocol
  (marked text, commit, UTF-16 ranges against UTF-8 text). Marked text emits no `Change`
  event; only the commit does.
- **Components.** gpui-kit supplies most of what the app needs: inputs, buttons, avatars,
  popovers, chat bubbles, a message scroller, themes, and a headless UI test harness.
  Switching the engine to `gpui-fast` is a single Cargo feature.
- **Size of the code.** The client is about 2,100 lines of Rust, tests included.

Problems and gaps:

- **Android.** GPUI has no Android platform. gpui-kit only leaves a hook
  (`Application::with_platform`) for one supplied by the application. This alone decides
  whether GPUI can replace Tauri for the whole app.
- **Video.** No GPUI video player works with gpui-kit 0.12 (`gpui-video-player` 0.1.3 pins
  `gpui-pre` 0.3.9). Video, and the stage and call UIs, would need a player built on GPUI's
  image surfaces.
- **Selectable text.** Post and message text is drawn as plain text, which the user cannot
  select or copy. That needs gpui-component's text views or custom work.
- **Fonts.** The default UI font on Linux had no bold face on the test machine, and text in
  scripts without an installed font (CJK here) renders as boxes; the webview falls back
  more gracefully.
- **Native verification is still manual.** The headless tests do not cover a real OS IME,
  the file picker (xdg-desktop-portal on Linux), animated GIF playback, scrolling feel, native
  Wayland, or the DM screens, which have been built but not yet exercised by hand.
- **Build weight.** The debug binary is about 1.3 GB (Tauri debug: about 0.86 GB) and the
  first build compiles the whole GPUI stack.
- **Core dependency.** rustls 0.23.48 deprecates `rustls::crypto::ring::default_provider`,
  which `proscenium-core` calls; the workspace will warn once its lockfile moves past
  0.23.46.

GPUI behaviours worth knowing when writing more of this:

- Events a view emits are delivered when the outermost update ends. In tests, run each
  user action in its own `update_window` (see `act` in `composer.rs`).
- A capture-phase action handler swallows the action only with `cx.stop_propagation()`.
- With edition 2024, a helper returning `impl IntoElement` captures the `&mut Context`
  borrow unless it is declared `+ use<>`.
- Simulating input on a GNOME desktop with XTest triggers the Remote Desktop consent
  prompt. Use the headless test platform instead.
