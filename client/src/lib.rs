//! The client for the Proscenium node, built on GPUI through gpui-kit.
//!
//! It runs the node of the `node` crate on its own Tokio runtime and shows its pages;
//! see the README. On the desktop `run` starts it; on Android the vendored gpui-mobile
//! supplies the platform and `android_main` starts it.

mod accent;
mod accounts;
mod activity;
mod align;
#[cfg(target_os = "android")]
mod android;
mod app;
mod assets;
mod attachments;
mod audio_route;
mod background;
mod bridge;
mod cache;
mod call;
mod clock;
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
mod notifications;
mod outdated;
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
mod report;
mod scale;
mod scanner;
#[cfg(target_os = "linux")]
mod scheme;
mod search;
mod sensitive;
mod servers;
#[cfg(target_os = "linux")]
mod single_instance;
mod stage;
#[cfg(test)]
mod test_node;
#[cfg(test)]
mod test_server;
mod thread;
mod translate;
mod updates;
mod util;
mod welcome;
#[cfg(windows)]
mod windows_instance;

use bridge::{GpuiFrontend, Node, UiMessage};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, AppContext, Application, WindowOptions};
use links::Incoming;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

type Error = Box<dyn std::error::Error>;

/// The app's identifier: its desktop app id and data directory, and the Android
/// application id.
const APP_ID: &str = "com.proscenium.app";

/// The app's name, as the window title and notifications show it.
const APP_NAME: &str = "Proscenium";

/// The log filter (`env_logger` syntax) on desktop, where `RUST_LOG` replaces it, and on
/// Android. Without a tracing subscriber, `tracing` logs the creation of a span, and each
/// value recorded on it, as a `log` record at the span's level: with the span's target,
/// or with `tracing::span` when it carries no field. iroh-gossip's error-level spans
/// would be logged as errors for every connection, so those targets are turned off.
const LOG_FILTER: &str = "info,iroh=warn,iroh_relay=warn,iroh_gossip=off,tracing=off,zbus=warn";

/// The node, started on a runtime that must outlive the application.
pub(crate) struct Started {
    runtime: Runtime,
    node: Node,
    messages: UnboundedReceiver<UiMessage>,
    /// The stored interface scale, in percent.
    scale: Option<u32>,
}

pub(crate) fn start_node(data_dir: PathBuf) -> Result<Started, Error> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (tx, messages) = tokio::sync::mpsc::unbounded_channel();
    let state = runtime.block_on(node::start(data_dir, Arc::new(GpuiFrontend(tx))))?;
    let pubkey = runtime.block_on(node::api::get_pubkey(&state))?;
    let scale = runtime
        .block_on(node::api::get_ui_scale(&state))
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

/// What starting the node found: the node, or a database it refused because an earlier
/// version made it (`outdated`).
enum Opening {
    Node(Started),
    OutdatedDatabase(PathBuf),
}

fn open_node(data_dir: PathBuf) -> Result<Opening, Error> {
    match start_node(data_dir.clone()) {
        Ok(started) => Ok(Opening::Node(started)),
        Err(e)
            if matches!(
                e.downcast_ref(),
                Some(node::error::AppError::OutdatedDatabase)
            ) =>
        {
            log::warn!("{e}");
            Ok(Opening::OutdatedDatabase(data_dir))
        }
        Err(e) => Err(e),
    }
}

/// Holds the node's runtime once the node runs; the runtime must outlive the application,
/// so its owner drops it after the application returns.
type RuntimeSlot = Rc<RefCell<Option<Runtime>>>;

/// Send the URLs the platform asks the app to open to `incoming`.
fn forward_opened_urls(application: &Application, incoming: UnboundedSender<Incoming>) {
    application.on_open_urls(move |urls| {
        for url in urls {
            let _ = incoming.send(Incoming::Link(url));
        }
    });
}

/// The accounts of the app's data directory `root`, and the node of the account in use
/// (`accounts`).
fn open_account(root: PathBuf) -> Result<(accounts::Accounts, Opening), Error> {
    let accounts = accounts::Accounts::load(root);
    let opening = open_node(accounts.active_dir())?;
    Ok((accounts, opening))
}

/// Sets the app up and opens its window, then acts on what reaches it from `incoming`.
/// On an outdated database the window first offers to start fresh, and shows the app once
/// the node started on an empty database.
fn launch(
    accounts: accounts::Accounts,
    opening: Opening,
    runtime: RuntimeSlot,
    incoming: UnboundedReceiver<Incoming>,
    options: WindowOptions,
    cx: &mut App,
) {
    gpui_kit::init(cx);
    translate::init();
    cx.set_global(accounts);
    Theme::change(ThemeMode::Dark, None, cx);
    #[cfg(target_os = "linux")]
    name_ui_font(cx);
    scale::init(cx);
    clock::init(cx);
    prompt::init(cx);

    let window = match opening {
        Opening::Node(started) => {
            let messages = install_node(started, &runtime, cx);
            let window = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| app::AppView::new(messages, window, cx))
            });
            cx.spawn(async move |cx| {
                let opened = window.await.map(|_| ());
                if opened.is_ok() {
                    cx.update(|cx| links::listen(incoming, cx));
                }
                opened
            })
        }
        Opening::OutdatedDatabase(data_dir) => {
            scale::apply(scale::DEFAULT_SCALE, cx);
            let on_started: outdated::OnStarted = Box::new(move |started, window, cx| {
                let messages = install_node(started, &runtime, cx);
                window.replace_root(cx, |window, cx| {
                    let app = cx.new(|cx| app::AppView::new(messages, window, cx));
                    gpui_kit::base::Root::new(app, window, cx)
                });
                links::listen(incoming, cx);
            });
            let window = gpui_kit::open_window(options, cx, move |_, cx| {
                cx.new(|_| outdated::OutdatedDatabaseView::new(data_dir, on_started))
            });
            cx.spawn(async move |_| window.await.map(|_| ()))
        }
    };
    cx.spawn(async move |cx| {
        if let Err(e) = window.await {
            log::error!("failed to open the window: {e}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Makes the started node the app's: keeps its runtime in `runtime`, applies its stored
/// interface scale, and stops the node when the app quits. Returns the node's messages.
fn install_node(
    started: Started,
    runtime: &RuntimeSlot,
    cx: &mut App,
) -> UnboundedReceiver<UiMessage> {
    let Started {
        runtime: started_runtime,
        node,
        messages,
        scale,
    } = started;
    *runtime.borrow_mut() = Some(started_runtime);
    scale::apply(scale.unwrap_or(scale::DEFAULT_SCALE), cx);
    cx.set_global(node);
    notifications::init(cx);
    background::init(cx);
    updates::init(cx);
    // A picked file larger than a blob may be is refused before it is copied.
    #[cfg(target_os = "android")]
    gpui_mobile::android::document_picker::set_max_file_size(protocol::MAX_BLOB_SIZE as u64);

    // GPUI gives quit handlers a fraction of a second, and the node may need several
    // seconds to close its connections, so the handler blocks until it is done.
    cx.on_app_quit(|cx| {
        Node::global(cx).shutdown_blocking();
        async {}
    })
    .detach();
    messages
}

/// Wait in a test for the window a `gpui_kit::open_window` task opens.
#[cfg(test)]
pub(crate) fn opened<V: 'static>(
    window: gpui_kit::Task<gpui_kit::Result<(gpui_kit::AnyWindowHandle, gpui_kit::Entity<V>)>>,
    cx: &gpui_kit::TestAppContext,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<V>) {
    cx.foreground_executor()
        .block_test(window)
        .expect("open test window")
}

/// The families GPUI draws `.SystemUIFont` with on Linux, in its order: the family it maps
/// the name to, then the installed families of its fallback stack
/// (`gpui::TextSystem::new`), past `.ZedMono` (Lilex, a monospace family) and `.ZedSans`
/// (IBM Plex Sans again).
#[cfg(target_os = "linux")]
const LINUX_UI_FONTS: [&str; 9] = [
    "IBM Plex Sans",
    "Helvetica",
    "Segoe UI",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Arial",
];

/// Names the first installed family of `LINUX_UI_FONTS` on the theme. Otherwise the
/// theme's `.SystemUIFont` is looked up as IBM Plex Sans, which most Linux desktops do not
/// install, and GPUI logs a warning for each weight before it uses a fallback;
/// gpui-component then names the fallback, but only after those lookups, and it skips a
/// family the app named.
#[cfg(target_os = "linux")]
fn name_ui_font(cx: &mut App) {
    let installed = cx.text_system().all_font_names();
    let family = LINUX_UI_FONTS
        .into_iter()
        .find(|family| installed.iter().any(|name| name == family));
    match family {
        Some(family) => Theme::update(cx, |theme| theme.font_family = family.into()),
        None => log::info!("no UI font of {LINUX_UI_FONTS:?} is installed"),
    }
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
/// `com.proscenium.app` in the platform data directory; the account in use keeps its
/// data there or in a directory below it (`accounts`). With the platform's data
/// directory, a launch while the app runs hands its arguments to the running app and
/// exits (`single_instance` on Linux, `windows_instance` on Windows), and on Linux the
/// app registers itself as the handler of `proscenium://` links (`scheme`; on Windows
/// the installer does); an app on a data directory of its own does neither.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn run() -> Result<(), Error> {
    use gpui_kit::{Bounds, TitlebarOptions, WindowBounds, px, size};

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(LOG_FILTER)).init();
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
    #[cfg(windows)]
    if own_dir.is_none() {
        match windows_instance::claim(&args, incoming.clone()) {
            Ok(windows_instance::Claim::Owner) => {}
            Ok(windows_instance::Claim::HandedOff) => {
                log::info!("the app is running already; it was handed this launch");
                return Ok(());
            }
            Err(e) => log::warn!("no single instance (the pipe failed): {e}"),
        }
    }
    if let Some(link) = links::from_args(&args) {
        let _ = incoming.send(Incoming::Link(link));
    }

    let data_dir = match own_dir {
        Some(dir) => PathBuf::from(dir),
        None => dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(APP_ID),
    };
    let (accounts, opening) = open_account(data_dir)?;
    let runtime = RuntimeSlot::default();

    let application = gpui_kit::application().with_assets(assets::AppAssets);
    forward_opened_urls(&application, incoming);
    application.run({
        let runtime = runtime.clone();
        move |cx| {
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
            launch(accounts, opening, runtime, incoming_receiver, options, cx);
        }
    });
    drop(runtime.take());
    Ok(())
}
