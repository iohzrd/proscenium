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
//! A process off screen also hears only silence from the microphone from Android 11,
//! unless the service declares that it records, which Android allows only for a service
//! that did so while the app was on screen. So while the user is in a call, or may speak
//! on a stage, the service runs with the microphone, even if the user turned running in
//! the background off; it then stops when the call or the speaking ends.
//!
//! How to keep running is a `Background` global, which the Android app sets
//! (`Background::android`) and the tests set to a record of their own; without it there
//! is nothing to ask for and no setting.

use crate::bridge::Node;
use gpui_kit::{App, Global, Task};
use node::api;
use protocol::Id;
use std::cell::RefCell;
use std::rc::Rc;

/// How the app runs off screen, while it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Running {
    /// The microphone keeps recording: the user is in a call or may speak on a stage.
    pub microphone: bool,
}

/// How to run off screen, if at all: as long as the user wants messages and posts
/// received (`keep_running`), or the microphone records.
pub fn wanted(keep_running: bool, microphone: bool) -> Option<Running> {
    (keep_running || microphone).then_some(Running { microphone })
}

/// What decides how the app runs off screen.
#[derive(Default)]
struct State {
    /// The user's setting, once read.
    keep_running: bool,
    /// The call that records, from its start until its end.
    call: Option<Id>,
    /// The user placed a call that the node has not reported yet.
    placing: bool,
    /// The user speaks on a stage, or asked to.
    stage: bool,
}

impl State {
    fn microphone(&self) -> bool {
        self.call.is_some() || self.placing || self.stage
    }

    fn wanted(&self) -> Option<Running> {
        wanted(self.keep_running, self.microphone())
    }
}

/// Runs the app off screen as asked (`Some`), or stops doing so (`None`).
#[derive(Clone)]
pub struct Background {
    ask: Rc<dyn Fn(Option<Running>) -> Result<(), String>>,
    state: Rc<RefCell<State>>,
}

impl Global for Background {}

impl Background {
    #[cfg_attr(
        not(any(target_os = "android", test)),
        expect(dead_code, reason = "only the Android app asks to keep running")
    )]
    pub fn new(ask: impl Fn(Option<Running>) -> Result<(), String> + 'static) -> Self {
        Self {
            ask: Rc::new(ask),
            state: Rc::default(),
        }
    }

    /// The foreground service of gpui-mobile, with the texts of its notification.
    #[cfg(target_os = "android")]
    pub fn android() -> Self {
        use crate::translate::tr;
        use gpui_mobile::android::background;
        Self::new(|running| match running {
            Some(Running { microphone }) => background::start(
                &tr!("Running in the background"),
                &tr!("{app} is running", app = crate::APP_NAME),
                &if microphone {
                    tr!("Keeping the microphone on for your call or stage.")
                } else {
                    tr!("Receiving messages and posts.")
                },
                microphone,
            ),
            None => background::stop(),
        })
    }

    /// Ask for what the state wants now.
    fn apply(&self) -> Result<(), String> {
        let wanted = self.state.borrow().wanted();
        (self.ask)(wanted)
    }

    /// Change the state with `change`, and ask for what it wants if the microphone
    /// changed: a call or a stage changing tells of its state again and again.
    fn change_microphone(&self, change: impl FnOnce(&mut State)) {
        let before = self.state.borrow().microphone();
        change(&mut self.state.borrow_mut());
        let after = self.state.borrow().microphone();
        if before != after
            && let Err(e) = self.apply()
        {
            log::warn!("asking to keep the microphone in the background ({after}): {e}");
        }
    }
}

/// Whether this app has to ask the system to keep running off screen, and so has the
/// setting for it.
pub fn supported(cx: &App) -> bool {
    cx.has_global::<Background>()
}

/// Keep the app running off screen, or stop doing so, as the user chose; a call or a
/// stage that records keeps it running until it ends. Asks again even when nothing
/// changed, which shows the notification of the service again. Without a `Background`
/// there is nothing to do.
pub fn keep(running: bool, cx: &App) -> Result<(), String> {
    match cx.try_global::<Background>() {
        Some(background) => {
            background.state.borrow_mut().keep_running = running;
            background.apply()
        }
        None => Ok(()),
    }
}

/// The call `call_id` records from the microphone (`true`: it is placed or under way),
/// or no longer does (`false`: it ended). Placing a call happens on screen, so the
/// microphone is asked for then, in time for a call answered while the app is off
/// screen.
pub fn set_call(call_id: &Id, recording: bool, cx: &App) {
    if let Some(background) = cx.try_global::<Background>() {
        background.change_microphone(|state| {
            // A call placed is reported first as ringing, or as over.
            state.placing = false;
            if recording {
                state.call = Some(call_id.clone());
            } else if state.call.as_ref() == Some(call_id) {
                state.call = None;
            }
        });
    }
}

/// The user placed a call (`true`), which the node reports with `set_call`, or placing it
/// failed (`false`).
pub fn set_placing(placing: bool, cx: &App) {
    if let Some(background) = cx.try_global::<Background>() {
        background.change_microphone(|state| state.placing = placing);
    }
}

/// The user speaks on a stage, or asked to speak, which they do on screen, so that the
/// microphone works once they are promoted off screen (`true`); or neither (`false`).
pub fn set_stage(speaking: bool, cx: &App) {
    if let Some(background) = cx.try_global::<Background>() {
        background.change_microphone(|state| state.stage = speaking);
    }
}

/// Keep the app running off screen from now on, unless the user turned that off. Called
/// once the node runs, while the app is on screen: Android allows the start only then.
/// Called again, it shows the notification of the service again (`notifications::init`).
pub fn init(cx: &mut App) {
    if supported(cx) {
        keep_as_stored(cx).detach();
    }
}

/// Read the user's setting, and ask to keep running if it says so.
fn keep_as_stored(cx: &mut App) -> Task<()> {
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
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use protocol::test_util::id;

    /// Whether the app asked a `Background` that grants everything to run off screen, in
    /// order.
    pub(crate) type Asked = Rc<RefCell<Vec<bool>>>;

    /// What the app asked of a `Background` that grants everything, in order.
    pub(crate) type AskedHow = Rc<RefCell<Vec<Option<Running>>>>;

    /// Make the app one that has to ask to keep running off screen; returns whether it
    /// asks to run.
    pub(crate) fn record(cx: &mut TestAppContext) -> Asked {
        let asked = Asked::default();
        cx.update(|cx| {
            let asked = asked.clone();
            cx.set_global(Background::new(move |running| {
                asked.borrow_mut().push(running.is_some());
                Ok(())
            }));
        });
        asked
    }

    /// As `record`, returning how it asks to run.
    pub(crate) fn record_how(cx: &mut TestAppContext) -> AskedHow {
        let asked = AskedHow::default();
        cx.update(|cx| {
            let asked = asked.clone();
            cx.set_global(Background::new(move |running| {
                asked.borrow_mut().push(running);
                Ok(())
            }));
        });
        asked
    }

    pub(crate) const RECEIVING: Option<Running> = Some(Running { microphone: false });
    pub(crate) const RECORDING: Option<Running> = Some(Running { microphone: true });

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
        // Done before the setting changes below, which it would otherwise read.
        let asking = cx.update(keep_as_stored);
        wait_until(cx, |_| asking.is_ready());
        assert!(asked.borrow().is_empty());

        node.run(|state| async move { api::set_run_in_background(&state, true).await });
        cx.update(init);
        wait_until(cx, |_| !asked.borrow().is_empty());
        assert_eq!(*asked.borrow(), [true]);
    }

    /// The app runs off screen while the user wants it to, or while the microphone
    /// records, and with the microphone only while it records.
    #[test]
    fn the_app_runs_off_screen_while_kept_or_recording() {
        assert_eq!(wanted(false, false), None);
        assert_eq!(wanted(true, false), RECEIVING);
        assert_eq!(wanted(false, true), RECORDING);
        assert_eq!(wanted(true, true), RECORDING);
    }

    /// A call keeps the microphone from its start to its end, whether or not the app
    /// keeps running in the background: with the setting off the service runs only for
    /// the call. The end of another call, or a call telling of its state again, changes
    /// nothing; a stage the user speaks on keeps the microphone after the call ended.
    #[gpui_kit::test]
    fn a_call_keeps_the_microphone_while_it_lasts(cx: &mut TestAppContext) {
        let asked = record_how(cx);
        let (call, other) = (id("call"), id("other"));
        cx.update(|cx| {
            keep(true, cx).unwrap();
            set_call(&call, true, cx);
            set_call(&call, true, cx);
            set_call(&other, false, cx);
            set_call(&call, false, cx);
        });
        assert_eq!(*asked.borrow(), [RECEIVING, RECORDING, RECEIVING]);

        asked.borrow_mut().clear();
        cx.update(|cx| {
            keep(false, cx).unwrap();
            set_call(&call, true, cx);
            set_call(&call, false, cx);
        });
        assert_eq!(*asked.borrow(), [None, RECORDING, None]);

        // The setting turned on and off during a call keeps the microphone.
        asked.borrow_mut().clear();
        cx.update(|cx| {
            set_call(&call, true, cx);
            keep(true, cx).unwrap();
            keep(false, cx).unwrap();
            set_stage(true, cx);
            set_call(&call, false, cx);
            set_stage(false, cx);
        });
        assert_eq!(*asked.borrow(), [RECORDING, RECORDING, RECORDING, None]);
    }

    /// A call placed keeps the microphone from the tap, through the node reporting it, to
    /// its end; placing one that fails lets go of it.
    #[gpui_kit::test]
    fn a_call_placed_keeps_the_microphone_from_the_tap(cx: &mut TestAppContext) {
        let asked = record_how(cx);
        let call = id("call");
        cx.update(|cx| {
            keep(false, cx).unwrap();
            set_placing(true, cx);
            set_call(&call, true, cx);
            set_call(&call, false, cx);
            set_placing(true, cx);
            set_placing(false, cx);
        });
        assert_eq!(*asked.borrow(), [None, RECORDING, None, RECORDING, None]);
    }
}
