//! A desktop test client for the Proscenium node, built on GPUI through gpui-kit.
//!
//! It runs the node from `proscenium-core` on its own Tokio runtime and shows the pages of
//! the Svelte client that it has been given so far; see the README. The data directory is `$PROSCENIUM_DATA_DIR`, or `com.proscenium.gpui` in the
//! platform data directory, so it never shares an identity with the Tauri app.

mod accent;
mod activity;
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
mod node;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod player;
mod post;
mod post_list;
mod preferences;
mod profile;
mod profile_editor;
mod qr;
mod recovery;
mod servers;
mod stage;
#[cfg(test)]
mod test_node;
#[cfg(test)]
mod test_server;
mod thread;
mod util;
mod welcome;

use app::AppView;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use node::{GpuiFrontend, Node};
use std::path::PathBuf;
use std::sync::Arc;

fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PROSCENIUM_DATA_DIR") {
        return PathBuf::from(dir);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("com.proscenium.gpui")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,iroh=warn,iroh_relay=warn,iroh_gossip=warn,tracing=warn,zbus=warn",
    ))
    .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let state = runtime.block_on(proscenium_core::start(
        data_dir(),
        Arc::new(GpuiFrontend(tx)),
    ))?;
    let pubkey = runtime.block_on(proscenium_core::api::get_pubkey(&state))?;
    let node = Node::new(state, runtime.handle().clone(), pubkey);

    gpui_kit::application()
        .with_assets(assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            cx.set_global(node);

            // GPUI gives quit handlers a fraction of a second, and the node may need several
            // seconds to close its connections, so the handler blocks until it is done.
            cx.on_app_quit(|cx| {
                Node::global(cx).shutdown_blocking();
                async {}
            })
            .detach();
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
                    title: Some("Proscenium (GPUI)".into()),
                    ..Default::default()
                }),
                app_id: Some("com.proscenium.gpui".into()),
                ..Default::default()
            };
            if let Err(e) = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| AppView::new(rx, window, cx))
            }) {
                log::error!("failed to open the window: {e}");
                cx.quit();
            }
        });
    Ok(())
}
