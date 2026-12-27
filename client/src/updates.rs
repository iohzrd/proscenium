//! The notice that a newer version is out.
//!
//! A desktop build is installed from the project's releases on GitHub, and nothing else
//! tells its user about a new one. The app therefore asks GitHub for the latest release,
//! `FIRST_CHECK` after it started and then once a day, and a bar above the page offers its
//! download page (`notice`). It downloads and installs nothing itself. "Later" hides the
//! bar until the version after that one; "Check for updates" in Preferences turns the
//! check off.
//!
//! Google Play updates the Android app, so there is no check there, nor in the tests:
//! only the desktop app sets the `Global` (`init`), and without it there is no setting.

use crate::bridge::Node;
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex};
use gpui_kit::{
    App, AppContext, Context, Div, Entity, FontWeight, Global, ParentElement, SharedString, Styled,
    Task, TestSupportExt, div, prelude::*,
};
use node::api::{self, Version};
use std::time::Duration;

/// GitHub's description of the project's latest release.
const LATEST_RELEASE: &str = "https://api.github.com/repos/iohzrd/proscenium/releases/latest";
/// The page of a release, before its tag.
const RELEASE_PAGE: &str = "https://github.com/iohzrd/proscenium/releases/tag/v";
/// How long after the start the first check runs, out of the way of connecting.
const FIRST_CHECK: Duration = Duration::from_secs(15);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long after a check that failed, for example offline, the next one runs.
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The version of this app.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// What is known about newer versions, and the setting whether to ask.
pub struct Updates {
    /// Where the latest release is asked for.
    source: String,
    current: Version,
    /// The version the notice names.
    available: Option<Version>,
    /// The stored setting, once read.
    enabled: Option<bool>,
    saving: bool,
    error: Option<SharedString>,
    _checks: Task<()>,
}

struct Shared(Entity<Updates>);

impl Global for Shared {}

/// Check for newer versions from now on, in a desktop build.
pub fn init(cx: &mut App) {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        return;
    }
    match Version::parse(CURRENT) {
        Some(current) => start(LATEST_RELEASE.into(), current, cx),
        None => log::warn!("version {CURRENT} is not compared with releases"),
    }
}

/// Check `source` for versions newer than `current` from now on.
fn start(source: String, current: Version, cx: &mut App) {
    let updates = cx.new(|cx| Updates::new(source, current, cx));
    cx.set_global(Shared(updates));
}

/// The checks of this app, if it makes any.
pub fn shared(cx: &App) -> Option<Entity<Updates>> {
    cx.try_global::<Shared>().map(|shared| shared.0.clone())
}

impl Updates {
    fn new(source: String, current: Version, cx: &mut Context<Self>) -> Self {
        let checks = cx.spawn(async move |this, cx| {
            let mut wait = FIRST_CHECK;
            loop {
                cx.background_executor().timer(wait).await;
                let Ok(check) = this.update(cx, |this, cx| this.check(cx)) else {
                    break;
                };
                wait = if check.await {
                    CHECK_INTERVAL
                } else {
                    RETRY_INTERVAL
                };
            }
        });
        Self {
            source,
            current,
            available: None,
            enabled: None,
            saving: false,
            error: None,
            _checks: checks,
        }
    }

    /// Ask for the latest release, unless the user turned that off. Returns whether that
    /// went well.
    fn check(&self, cx: &mut Context<Self>) -> Task<bool> {
        let source = self.source.clone();
        let fetch = Node::global(cx).call(move |state| async move {
            if !api::get_check_for_updates(&state).await? {
                return Ok(None);
            }
            let latest = api::latest_release(&state, &source).await?;
            let dismissed = api::get_dismissed_update(&state).await?;
            Ok(Some(latest).filter(|latest| dismissed != Some(*latest)))
        });
        cx.spawn(async move |this, cx| {
            let latest = match fetch.await {
                Ok(latest) => latest,
                Err(e) => {
                    log::info!("checking for a newer version: {e}");
                    return false;
                }
            };
            let _ = this.update(cx, |this, cx| {
                // Turned off while the answer was on its way.
                let wanted = this.enabled != Some(false);
                this.available = latest.filter(|latest| wanted && *latest > this.current);
                cx.notify();
            });
            true
        })
    }

    /// Read the setting, for the Preferences page.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        let fetch =
            Node::global(cx).call(|state| async move { api::get_check_for_updates(&state).await });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(enabled) => this.enabled = Some(enabled),
                    Err(e) => this.error = Some(tr!("Error: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The stored setting, once read and while it is not being changed.
    pub fn changeable(&self) -> Option<bool> {
        self.enabled.filter(|_| !self.saving)
    }

    /// Whether the app checks, as far as is known.
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    /// Store the other setting. Turned on, check at once; turned off, the notice leaves.
    pub fn flip(&mut self, cx: &mut Context<Self>) {
        let Some(enabled) = self.changeable() else {
            return;
        };
        let next = !enabled;
        self.saving = true;
        self.error = None;
        let set = Node::global(cx)
            .call(move |state| async move { api::set_check_for_updates(&state, next).await });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.enabled = Some(next);
                        if next {
                            this.check(cx).detach();
                        } else {
                            this.available = None;
                        }
                    }
                    Err(e) => this.error = Some(tr!("Error: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Hide the notice until a version after the one it names.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.available.take() else {
            return;
        };
        let set = Node::global(cx)
            .call(move |state| async move { api::set_dismissed_update(&state, version).await });
        cx.background_spawn(async move {
            if let Err(e) = set.await {
                log::warn!("storing the update put off: {e}");
            }
        })
        .detach();
        cx.notify();
    }
}

/// The bar that names a newer version, if there is one.
pub fn notice(cx: &App) -> Option<impl IntoElement + use<>> {
    let updates = shared(cx)?;
    let version = updates.read(cx).available?;
    let theme = cx.theme();
    let bar: Div = h_flex();
    Some(
        bar.id("update-notice")
            .test_support()
            .w_full()
            .flex_none()
            .gap_2()
            .px_4()
            .py_2()
            .items_center()
            .bg(theme.primary.opacity(0.12))
            .border_b_1()
            .border_color(theme.primary.opacity(0.4))
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr!(
                        "{app} {version} is available",
                        app = crate::APP_NAME,
                        version = version
                    )),
            )
            .child(
                Button::new("download-update")
                    .label(tr!("Download"))
                    .small()
                    .primary()
                    .on_click(move |_, _, cx| cx.open_url(&format!("{RELEASE_PAGE}{version}"))),
            )
            .child(
                Button::new("dismiss-update")
                    .label(tr!("Later"))
                    .small()
                    .ghost()
                    .on_click(move |_, _, cx| updates.update(cx, |this, cx| this.dismiss(cx))),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::test_node::{TestNode, wait_until};
    use crate::test_server::TestServer;
    use gpui_kit::{AnyWindowHandle, TestAppContext};
    use std::sync::{Arc, Mutex};

    /// A server whose latest release has the tag in the mutex, and an app of version 0.3.1
    /// that asks it.
    fn app(
        node: &mut TestNode,
        tag: &str,
        cx: &mut TestAppContext,
    ) -> (TestServer, Arc<Mutex<String>>, AnyWindowHandle) {
        node.set_profile("Tess");
        let tag = Arc::new(Mutex::new(tag.to_string()));
        let served = tag.clone();
        let server = TestServer::start(move |_, _| {
            let tag = served.lock().expect("tag");
            (200, format!(r#"{{"tag_name":"{tag}","name":"A release"}}"#))
        });
        let source = format!("{}/latest", server.url());
        let current = Version::parse("0.3.1").expect("a version");
        cx.update(|cx| start(source, current, cx));
        let (window, _) = open(cx, node.take_events());
        (server, tag, window)
    }

    /// Let `time` pass and the check that is then due end, the `count`th in all.
    fn check(time: Duration, count: usize, server: &TestServer, cx: &mut TestAppContext) {
        cx.executor().advance_clock(time);
        wait_until(cx, |_| server.requests().len() == count);
        // The answer reaches the app after the server sent it.
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
    }

    #[gpui_kit::test]
    fn a_newer_version_shows_until_it_is_put_off(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let (server, tag, window) = app(&mut node, "v0.3.2", cx);
        cx.run_until_parked();
        assert!(server.requests().is_empty(), "the start is not delayed");

        check(FIRST_CHECK, 1, &server, cx);
        assert_eq!(server.requests(), ["GET /latest"]);
        assert!(shows(window, "update-notice", cx));
        click(window, "download-update", cx);
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://github.com/iohzrd/proscenium/releases/tag/v0.3.2")
        );

        click(window, "dismiss-update", cx);
        assert!(!shows(window, "update-notice", cx));
        let stored = || node.run(|state| async move { api::get_dismissed_update(&state).await });
        wait_until(cx, |_| stored() == Version::parse("0.3.2"));
        // The same version stays hidden the next day; the one after it shows.
        check(CHECK_INTERVAL, 2, &server, cx);
        assert!(!shows(window, "update-notice", cx));
        *tag.lock().expect("tag") = "v0.3.10".into();
        check(CHECK_INTERVAL, 3, &server, cx);
        assert!(shows(window, "update-notice", cx));
    }

    #[gpui_kit::test]
    fn the_same_or_an_unreadable_version_shows_nothing(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let (server, tag, window) = app(&mut node, "v0.3.1", cx);
        check(FIRST_CHECK, 1, &server, cx);
        assert!(!shows(window, "update-notice", cx));
        *tag.lock().expect("tag") = "nightly".into();
        check(CHECK_INTERVAL, 2, &server, cx);
        assert!(!shows(window, "update-notice", cx));
        // That check failed, so the next one comes sooner.
        *tag.lock().expect("tag") = "v1.0.0".into();
        check(RETRY_INTERVAL, 3, &server, cx);
        assert!(shows(window, "update-notice", cx));
    }

    #[gpui_kit::test]
    fn the_check_is_turned_off_and_on_in_preferences(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let (server, _tag, window) = app(&mut node, "v0.3.2", cx);
        check(FIRST_CHECK, 1, &server, cx);
        assert!(shows(window, "update-notice", cx));

        let updates = cx.update(|cx| shared(cx)).expect("checks");
        let setting = |cx: &mut TestAppContext| updates.read_with(cx, |u, _| u.changeable());
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| setting(cx) == Some(true));
        reveal(window, "preferences-page", "check-for-updates", cx);
        assert!(shows(window, "app-version", cx));
        click(window, "check-for-updates", cx);
        wait_until(cx, |cx| setting(cx) == Some(false));
        assert!(!shows(window, "update-notice", cx));
        // Nothing is asked while it is off.
        cx.executor().advance_clock(CHECK_INTERVAL);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
        assert_eq!(server.requests().len(), 1);

        // Turned on, it asks at once.
        reveal(window, "preferences-page", "check-for-updates", cx);
        click(window, "check-for-updates", cx);
        wait_until(cx, |cx| setting(cx) == Some(true));
        check(Duration::ZERO, 2, &server, cx);
        assert!(shows(window, "update-notice", cx));
    }

    /// Without the `Global`, as on Android, there is no setting; the version still shows.
    #[gpui_kit::test]
    fn an_app_that_does_not_check_has_no_setting(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, _app) = open(cx, node.take_events());
        click(window, "nav-preferences", cx);
        reveal(window, "preferences-page", "app-version", cx);
        assert!(!shows(window, "check-for-updates", cx));
    }
}
