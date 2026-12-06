//! A test client for the Proscenium node, built on GPUI through gpui-kit.
//!
//! It runs the node from `proscenium-core` on its own Tokio runtime and shows the pages of
//! the Svelte client; see the README. On the desktop `run` starts it; on Android the
//! vendored gpui-mobile supplies the platform and `android_main` starts it.

mod accent;
mod activity;
#[cfg(target_os = "android")]
mod android;
mod app;
mod assets;
mod attachments;
mod cache;
mod call;
mod composer;
mod devices;
mod discover;
mod feed;
mod follows;
mod legal;
mod lightbox;
mod messages;
mod microphone;
mod node;
mod notifications;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod player;
mod post;
mod post_list;
mod preferences;
mod profile;
mod profile_editor;
mod qr;
mod recovery;
mod scale;
mod servers;
mod stage;
#[cfg(test)]
mod test_node;
#[cfg(test)]
mod test_server;
mod thread;
mod util;
mod welcome;

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, AppContext, WindowOptions};
use node::{GpuiFrontend, Node, UiMessage};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::UnboundedReceiver;

type Error = Box<dyn std::error::Error>;

/// The app's identifier: its desktop app id and data directory, and the Android
/// application id.
const APP_ID: &str = "com.proscenium.gpui";

/// The app's name, as the window title and notifications show it.
const APP_NAME: &str = "Proscenium (GPUI)";

/// The node, started on a runtime that must outlive the application.
struct Started {
    runtime: Runtime,
    node: Node,
    messages: UnboundedReceiver<UiMessage>,
    /// The stored interface scale, in percent.
    scale: Option<u32>,
}

fn start_node(data_dir: PathBuf) -> Result<Started, Error> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (tx, messages) = tokio::sync::mpsc::unbounded_channel();
    let state = runtime.block_on(proscenium_core::start(data_dir, Arc::new(GpuiFrontend(tx))))?;
    let pubkey = runtime.block_on(proscenium_core::api::get_pubkey(&state))?;
    let scale = runtime
        .block_on(proscenium_core::api::get_ui_scale(&state))
        .unwrap_or_else(|e| {
            log::warn!("loading the interface scale: {e}");
            None
        });
    let node = Node::new(state, runtime.handle().clone(), pubkey);
    Ok(Started {
        runtime,
        node,
        messages,
        scale,
    })
}

/// Sets the app up and opens its window.
fn launch(
    node: Node,
    messages: UnboundedReceiver<UiMessage>,
    scale: Option<u32>,
    options: WindowOptions,
    cx: &mut App,
) {
    gpui_kit::init(cx);
    Theme::change(ThemeMode::Dark, None, cx);
    scale::init(cx);
    scale::apply(scale.unwrap_or(scale::DEFAULT_SCALE), cx);
    cx.set_global(node);
    notifications::init(cx);

    // GPUI gives quit handlers a fraction of a second, and the node may need several
    // seconds to close its connections, so the handler blocks until it is done.
    cx.on_app_quit(|cx| {
        Node::global(cx).shutdown_blocking();
        async {}
    })
    .detach();

    if let Err(e) = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| app::AppView::new(messages, window, cx))
    }) {
        log::error!("failed to open the window: {e}");
        cx.quit();
    }
}

/// Runs the desktop app. The data directory is `$PROSCENIUM_DATA_DIR`, or
/// `com.proscenium.gpui` in the platform data directory, so it never shares an identity
/// with the Tauri app.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn run() -> Result<(), Error> {
    use gpui_kit::{Bounds, TitlebarOptions, WindowBounds, px, size};

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,iroh=warn,iroh_relay=warn,iroh_gossip=warn,tracing=warn,zbus=warn",
    ))
    .init();

    let data_dir = match std::env::var_os("PROSCENIUM_DATA_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(APP_ID),
    };
    let Started {
        runtime,
        node,
        messages,
        scale,
    } = start_node(data_dir)?;

    gpui_kit::application()
        .with_assets(assets::AppAssets)
        .run(move |cx| {
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1100.), px(820.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some(APP_NAME.into()),
                    ..Default::default()
                }),
                app_id: Some(APP_ID.into()),
                ..Default::default()
            };
            launch(node, messages, scale, options, cx);
        });
    drop(runtime);
    Ok(())
}
