//! Receiving while the app is not on screen.
//!
//! A desktop app runs until it is quit. Android freezes an app's process seconds after
//! the app left the screen, and with it the node: messages, mentions and posts then wait
//! until the app is opened again, since the devices that send them reach this one
//! directly. The Android app therefore asks the system to keep the process running, with
//! a foreground service (gpui-mobile's `android::background`), which Android shows as an
//! ongoing notification. The user can turn that off in Preferences; the node stores the
//! choice (`api::get_run_in_background`).
//!
//! The process ends with the app's activity (`android.rs`), so nothing is received after
//! the app was swiped away or the phone restarted, until the app is opened again.
//!
//! How to keep running is a `Background` global, which the Android app sets
//! (`Background::android`) and the tests set to a record of their own; without it there
//! is nothing to ask for and no setting.

use crate::bridge::Node;
use gpui_kit::{App, Global};
use node::api;
use std::rc::Rc;

/// Keeps the app running off screen (`true`) or stops doing so (`false`).
#[derive(Clone)]
pub struct Background(Rc<dyn Fn(bool) -> Result<(), String>>);

impl Global for Background {}

impl Background {
    #[cfg_attr(
        not(any(target_os = "android", test)),
        expect(dead_code, reason = "only the Android app asks to keep running")
    )]
    pub fn new(keep: impl Fn(bool) -> Result<(), String> + 'static) -> Self {
        Self(Rc::new(keep))
    }

    /// The foreground service of gpui-mobile, with the texts of its notification.
    #[cfg(target_os = "android")]
    pub fn android() -> Self {
        use crate::translate::tr;
        use gpui_mobile::android::background;
        Self::new(|keep| {
            if keep {
                background::start(
                    &tr!("Running in the background"),
                    &tr!("{app} is running", app = crate::APP_NAME),
                    &tr!("Receiving messages and posts."),
                )
            } else {
                background::stop()
            }
        })
    }
}

/// Whether this app has to ask the system to keep running off screen, and so has the
/// setting for it.
pub fn supported(cx: &App) -> bool {
    cx.has_global::<Background>()
}

/// Keep the app running off screen, or stop doing so. Without a `Background` there is
/// nothing to do.
pub fn keep(running: bool, cx: &App) -> Result<(), String> {
    match cx.try_global::<Background>() {
        Some(background) => (background.0)(running),
        None => Ok(()),
    }
}

/// Keep the app running off screen from now on, unless the user turned that off. Called
/// once the node runs, while the app is on screen: Android allows the start only then.
/// Called again, it shows the notification of the service again (`notifications::init`).
pub fn init(cx: &mut App) {
    if !supported(cx) {
        return;
    }
    let stored =
        Node::global(cx).call(|state| async move { api::get_run_in_background(&state).await });
    cx.spawn(async move |cx| match stored.await {
        Ok(true) => cx.update(|cx| {
            if let Err(e) = keep(true, cx) {
                log::warn!("asking to keep running in the background: {e}");
            }
        }),
        Ok(false) => {}
        Err(e) => log::warn!("reading whether to keep running in the background: {e}"),
    })
    .detach();
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use std::cell::RefCell;

    /// What the app asked of a `Background` that grants everything, in order.
    pub(crate) type Asked = Rc<RefCell<Vec<bool>>>;

    /// Make the app one that has to ask to keep running off screen; returns what it asks.
    pub(crate) fn record(cx: &mut TestAppContext) -> Asked {
        let asked = Asked::default();
        cx.update(|cx| {
            let asked = asked.clone();
            cx.set_global(Background::new(move |keep| {
                asked.borrow_mut().push(keep);
                Ok(())
            }));
        });
        asked
    }

    /// The app asks to keep running when it starts, unless the user turned that off; an
    /// app that does not have to ask (a desktop) has nothing to do.
    #[gpui_kit::test]
    fn the_app_asks_to_keep_running_unless_that_was_turned_off(cx: &mut TestAppContext) {
        let node = TestNode::start(cx);
        cx.update(|cx| {
            assert!(!supported(cx));
            init(cx);
            assert_eq!(keep(true, cx), Ok(()));
        });

        let asked = record(cx);
        assert!(cx.update(|cx| supported(cx)));
        node.run(|state| async move { api::set_run_in_background(&state, false).await });
        cx.update(init);
        // The answer of this later call arrives after the one `init` waits for.
        assert!(!node.run(|state| async move { api::get_run_in_background(&state).await }));
        cx.run_until_parked();
        assert!(asked.borrow().is_empty());

        node.run(|state| async move { api::set_run_in_background(&state, true).await });
        cx.update(init);
        wait_until(cx, |_| !asked.borrow().is_empty());
        assert_eq!(*asked.borrow(), [true]);
    }
}
