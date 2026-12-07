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
mod audio_route;
mod cache;
mod call;
mod composer;
mod devices;
mod discover;
mod feed;
mod follows;
mod haptics;
mod legal;
mod lightbox;
mod links;
mod messages;
mod microphone;
mod node;
mod notifications;
mod pictures;
#[cfg(not(target_os = "ios"))]
mod player;
mod post;
mod post_list;
mod preferences;
mod profile;
mod profile_editor;
mod prompt;
mod qr;
mod recovery;
mod scale;
mod scanner;
#[cfg(target_os = "linux")]
mod scheme;
mod servers;
#[cfg(target_os = "linux")]
mod single_instance;
mod stage;
#[cfg(test)]
mod test_node;
#[cfg(test)]
mod test_server;
mod thread;
mod util;
mod welcome;

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, AppContext, Application, WindowOptions};
use links::Incoming;
use node::{GpuiFrontend, Node, UiMessage};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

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

/// Send the URLs the platform asks the app to open to `incoming`.
fn forward_opened_urls(application: &Application, incoming: UnboundedSender<Incoming>) {
    application.on_open_urls(move |urls| {
        for url in urls {
            let _ = incoming.send(Incoming::Link(url));
        }
    });
}

/// Sets the app up and opens its window, then acts on what reaches it from `incoming`.
fn launch(
    node: Node,
    messages: UnboundedReceiver<UiMessage>,
    incoming: UnboundedReceiver<Incoming>,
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
    prompt::init(cx);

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
        return;
    }
    links::listen(incoming, cx);
}

/// Makes glibc serve every allocation of 1 MiB or more with its own `mmap`, so that
/// freeing it returns the memory to the system.
///
/// By default glibc raises this threshold to the size of each large block freed, up to
/// 32 MiB, and then serves blocks below it from its heaps, which keep freed memory. The
/// buffers of picture decoding (`pictures.rs`) are mostly below 32 MiB: with the default,
/// scrolling past 24 twelve-megapixel photos left about 400 MB freed but kept.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn return_large_frees_to_the_system() {
    const THRESHOLD: libc::c_int = 1 << 20;
    // SAFETY: `mallopt` only changes allocator parameters; it is called before any other
    // thread starts.
    if unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, THRESHOLD) } == 0 {
        log::warn!("setting the mmap threshold failed");
    }
}

/// Runs the desktop app. The data directory is `$PROSCENIUM_DATA_DIR`, or
/// `com.proscenium.gpui` in the platform data directory, so it never shares an identity
/// with the Tauri app. With the platform's data directory, on Linux, a launch while the
/// app runs hands its arguments to the running app and exits (`single_instance`), and
/// the app registers itself as the handler of `proscenium://` links (`scheme`); an app
/// on a data directory of its own does neither.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn run() -> Result<(), Error> {
    use gpui_kit::{Bounds, TitlebarOptions, WindowBounds, px, size};

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,iroh=warn,iroh_relay=warn,iroh_gossip=warn,tracing=warn,zbus=warn",
    ))
    .init();
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    return_large_frees_to_the_system();

    let own_dir = std::env::var_os("PROSCENIUM_DATA_DIR");
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let (incoming, incoming_receiver) = links::channel();
    #[cfg(target_os = "linux")]
    let _instance = match own_dir {
        Some(_) => None,
        None => {
            use single_instance::Claim;
            let claim = single_instance::claim(None, args.clone(), incoming.clone());
            match futures_lite::future::block_on(claim) {
                Ok(Claim::Owner(connection)) => {
                    std::thread::spawn(|| {
                        if let Err(e) = scheme::register() {
                            log::warn!("registering the proscenium:// handler failed: {e}");
                        }
                    });
                    Some(connection)
                }
                Ok(Claim::HandedOff) => {
                    log::info!("the app is running already; it was handed this launch");
                    return Ok(());
                }
                Err(e) => {
                    log::warn!("no single instance (the session bus failed): {e}");
                    None
                }
            }
        }
    };
    if let Some(link) = links::from_args(&args) {
        let _ = incoming.send(Incoming::Link(link));
    }

    let data_dir = match own_dir {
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

    let application = gpui_kit::application().with_assets(assets::AppAssets);
    forward_opened_urls(&application, incoming);
    application.run(move |cx| {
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
        launch(node, messages, incoming_receiver, scale, options, cx);
    });
    drop(runtime);
    Ok(())
}
