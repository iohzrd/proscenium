//! The call overlay: the peer of a call and its state, with Answer and Decline, Cancel,
//! Mute, the audio devices and Hang up.

use crate::audio_route::AudioRoute;
use crate::background;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::microphone;
use crate::post::avatar;
use crate::scale::ScaledAvatar;
use crate::translate::{tr, tr_key};
use gpui_kit::base::Selectable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Task, TestSupportExt, Window, div, hsla, prelude::*, rems,
};
use node::error::CmdResult;
use node::types::CallState;
use node::{AppState, api};
use protocol::{Id, Pubkey};
use std::sync::Arc;
use std::time::Duration;

/// How long an ended or failed call stays shown.
pub const END_DISPLAY: Duration = Duration::from_secs(2);

/// The audio devices a live call can switch to, listed when asked for: listing opens
/// each device.
#[derive(Default)]
struct Devices {
    shown: bool,
    listing: bool,
    lists: Option<(Vec<String>, Vec<String>)>,
    /// On Android, the picker of where the call plays, in place of the lists.
    route: Option<Entity<AudioRoute>>,
}

/// One call, from its first state to its end; the next call gets a new view.
pub struct CallView {
    call_id: Id,
    peer: Pubkey,
    state: CallState,
    cache: Entity<Cache>,
    muted: bool,
    /// From the click on Answer until the state changes or answering fails.
    accepting: bool,
    error: Option<SharedString>,
    /// Seconds the call has been active.
    duration: u64,
    _timer: Option<Task<()>>,
    devices: Devices,
}

impl CallView {
    pub fn new(
        call_id: Id,
        peer: Pubkey,
        state: CallState,
        cache: Entity<Cache>,
        cx: &mut Context<Self>,
    ) -> Self {
        cache.update(cx, |cache, cx| cache.load_profiles([peer.clone()], cx));
        let mut this = Self {
            call_id,
            peer,
            state: CallState::Ringing,
            cache,
            muted: false,
            accepting: false,
            error: None,
            duration: 0,
            _timer: None,
            devices: Devices::default(),
        };
        this.set_state(state, cx);
        this
    }

    pub fn call_id(&self) -> &Id {
        &self.call_id
    }

    pub fn set_state(&mut self, state: CallState, cx: &mut Context<Self>) {
        self.accepting = false;
        // The microphone keeps recording off screen from the moment the call is placed
        // (on screen, in time for a peer who answers while the app is off screen) or
        // under way, until it ends.
        match state {
            CallState::Ringing | CallState::Active => background::set_call(&self.call_id, true, cx),
            CallState::Ended | CallState::Failed => background::set_call(&self.call_id, false, cx),
            CallState::Incoming => {}
        }
        if state == CallState::Active && (self.state != CallState::Active || self._timer.is_none())
        {
            self.duration = 0;
            self._timer = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this
                        .update(cx, |this, cx| {
                            this.duration += 1;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        } else if state != CallState::Active {
            self._timer = None;
        }
        self.state = state;
        cx.notify();
    }

    /// Run `op` on the node; a failure is shown as `failure` with its `{error}`.
    fn run<T, F, Fut>(
        &mut self,
        failure: &'static str,
        op: F,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        F: FnOnce(Arc<AppState>) -> Fut + 'static,
        Fut: Future<Output = CmdResult<T>> + Send + 'static,
    {
        self.error = None;
        let task = Node::global(cx).call(op);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(value) => done(this, value, cx),
                    Err(e) => {
                        this.accepting = false;
                        this.error = Some(crate::translate::format(
                            failure,
                            &[("error", &e as &dyn std::fmt::Display)],
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn accept(&mut self, cx: &mut Context<Self>) {
        if self.accepting {
            return;
        }
        self.accepting = true;
        // The microphone is asked for once it may be used, while the user is on screen:
        // the node reports the call under way only once the peer has the answer, which
        // can be after the user put the phone to their ear and the screen went off.
        self.run(
            tr_key!("Failed to answer: {error}"),
            |_| async { Ok(microphone::ensure_permission().await?) },
            |this, (), cx| {
                let call_id = this.call_id.clone();
                background::set_call(&call_id, true, cx);
                this.run(
                    tr_key!("Failed to answer: {error}"),
                    |state| async move { api::accept_call(&state, call_id).await },
                    |_, (), _| {},
                    cx,
                );
            },
            cx,
        );
    }

    fn reject(&mut self, cx: &mut Context<Self>) {
        let call_id = self.call_id.clone();
        self.run(
            tr_key!("Failed to decline: {error}"),
            |state| async move { api::reject_call(&state, call_id).await },
            |_, (), _| {},
            cx,
        );
    }

    fn hang_up(&mut self, cx: &mut Context<Self>) {
        self.run(
            tr_key!("Failed to hang up: {error}"),
            |state| async move { api::hangup_call(&state).await },
            |_, (), _| {},
            cx,
        );
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.run(
            tr_key!("Failed to change mute: {error}"),
            |state| async move { api::toggle_mute_call(&state).await },
            |this, muted, _| this.muted = muted,
            cx,
        );
    }

    fn toggle_devices(&mut self, cx: &mut Context<Self>) {
        self.devices.shown = !self.devices.shown;
        if cfg!(target_os = "android") {
            if self.devices.shown && self.devices.route.is_none() {
                self.devices.route = Some(cx.new(AudioRoute::new));
            }
        } else if self.devices.shown && self.devices.lists.is_none() && !self.devices.listing {
            self.devices.listing = true;
            let list = cx.background_spawn(async {
                let inputs: Vec<String> = api::list_audio_input_devices()
                    .into_iter()
                    .map(|device| device.name)
                    .collect();
                let outputs: Vec<String> = api::list_audio_output_devices()
                    .into_iter()
                    .map(|device| device.name)
                    .collect();
                (inputs, outputs)
            });
            cx.spawn(async move |this, cx| {
                let lists = list.await;
                let _ = this.update(cx, |this, cx| {
                    this.devices.listing = false;
                    this.devices.lists = Some(lists);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn switch_device(&mut self, input: bool, name: String, cx: &mut Context<Self>) {
        self.run(
            tr_key!("Failed to switch the device: {error}"),
            move |state| async move {
                if input {
                    api::switch_call_input_device(&state, name).await
                } else {
                    api::switch_call_output_device(&state, name).await
                }
            },
            |_, (), _| {},
            cx,
        );
    }

    fn status(&self) -> String {
        match self.state {
            CallState::Ringing => tr!("Calling...").to_string(),
            CallState::Incoming if self.accepting => tr!("Connecting...").to_string(),
            CallState::Incoming => tr!("Incoming call").to_string(),
            CallState::Active => format!("{}:{:02}", self.duration / 60, self.duration % 60),
            CallState::Failed => tr!("Call failed").to_string(),
            CallState::Ended => tr!("Call ended").to_string(),
        }
    }

    fn devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        if let Some(route) = &self.devices.route {
            return div()
                .id("call-devices")
                .test_support()
                .w_full()
                .child(route.clone());
        }
        let body = match &self.devices.lists {
            None => div()
                .text_sm()
                .text_color(muted)
                .child(tr!("Listing devices..."))
                .into_any_element(),
            Some((inputs, outputs)) => {
                let mut list = v_flex().gap_1();
                for (input, names) in [(true, inputs), (false, outputs)] {
                    let kind = if input { "input" } else { "output" };
                    list = list.child(div().text_xs().text_color(muted).child(if input {
                        tr!("Microphone")
                    } else {
                        tr!("Speaker")
                    }));
                    list = list.child(h_flex().gap_1().flex_wrap().children(
                        names.iter().enumerate().map(|(ix, name)| {
                            let name = name.clone();
                            Button::new(SharedString::from(format!("call-{kind}-{ix}")))
                                .label(name.clone())
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.switch_device(input, name.clone(), cx)
                                }))
                        }),
                    ));
                }
                list.into_any_element()
            }
        };
        div().id("call-devices").test_support().w_full().child(body)
    }
}

impl Render for CallView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, border, danger, muted) = (
            theme.background,
            theme.border,
            theme.danger,
            theme.muted_foreground,
        );
        let cache = self.cache.read(cx);
        let name = cache.display_name(&self.peer);
        let picture = avatar(cache, &self.peer).scaled(Size::Large);
        let actions = match self.state {
            CallState::Ringing => h_flex().child(
                Button::new("call-cancel")
                    .label(tr!("Cancel"))
                    .danger()
                    .on_click(cx.listener(|this, _, _, cx| this.hang_up(cx))),
            ),
            CallState::Incoming => h_flex()
                .gap_2()
                .child(
                    Button::new("call-answer")
                        .label(if self.accepting {
                            tr!("Answering...")
                        } else {
                            tr!("Answer")
                        })
                        .primary()
                        .disabled(self.accepting)
                        .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
                )
                .child(
                    Button::new("call-decline")
                        .label(tr!("Decline"))
                        .danger()
                        .on_click(cx.listener(|this, _, _, cx| this.reject(cx))),
                ),
            CallState::Active => h_flex()
                .gap_2()
                .child(
                    Button::new("call-mute")
                        .label(if self.muted {
                            tr!("Unmute")
                        } else {
                            tr!("Mute")
                        })
                        .outline()
                        .selected(self.muted)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                )
                .child(
                    Button::new("call-audio")
                        .label(tr!("Audio"))
                        .outline()
                        .selected(self.devices.shown)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_devices(cx))),
                )
                .child(
                    Button::new("call-hangup")
                        .label(tr!("Hang up"))
                        .danger()
                        .on_click(cx.listener(|this, _, _, cx| this.hang_up(cx))),
                ),
            CallState::Ended | CallState::Failed => h_flex(),
        };
        let status_color = if self.state == CallState::Failed {
            danger
        } else {
            muted
        };
        div()
            .id("call-overlay")
            .test_support()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.6))
            .child(
                v_flex()
                    .w(rems(20.))
                    .gap_3()
                    .p_6()
                    .items_center()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .child(picture)
                    .child(
                        div()
                            .id("call-peer")
                            .test_support()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .id("call-status")
                            .test_support()
                            .text_color(status_color)
                            .child(self.status()),
                    )
                    .child(actions)
                    .when(
                        self.state == CallState::Active && self.devices.shown,
                        |card| card.child(self.devices(cx)),
                    )
                    .when_some(self.error.clone(), |card, error| {
                        card.child(
                            div()
                                .id("call-error")
                                .test_support()
                                .text_sm()
                                .text_color(danger)
                                .child(error),
                        )
                    }),
            )
    }
}

impl CallView {
    #[cfg(test)]
    pub fn status_text(&self) -> String {
        self.status()
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use node::host::AppEvent;
    use node::types::CallEvent;
    use protocol::short_id;
    use protocol::test_util::*;

    /// Calls are not placed or answered here: answering opens the microphone. The node's
    /// call events are delivered as it would emit them.
    #[gpui_kit::test]
    fn calls_are_shown_from_ringing_to_their_end(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let peer = pk("peer");
        let emit = |call_id: &Id, state: CallState| {
            node.emit(AppEvent::CallState(CallEvent {
                call_id: call_id.clone(),
                peer_pubkey: peer.clone(),
                state,
            }))
        };
        let call = |cx: &mut TestAppContext| app.read_with(cx, |app, _| app.call());
        let status = |cx: &mut TestAppContext| {
            call(cx).map(|call| call.read_with(cx, |call, _| call.status_text()))
        };

        emit(&id("first"), CallState::Incoming);
        wait_until(cx, |cx| shows(window, "call-overlay", cx));
        assert_eq!(status(cx).as_deref(), Some("Incoming call"));
        assert!(shows(window, "call-answer", cx));
        let first = call(cx).expect("the call");
        first.read_with(cx, |call, cx| {
            assert_eq!(call.cache.read(cx).display_name(&peer), short_id(&peer));
        });
        // The node has no such call, so declining fails and says so.
        click(window, "call-decline", cx);
        wait_until(cx, |cx| {
            first.read_with(cx, |call, _| call.error().is_some())
        });
        assert!(shows(window, "call-error", cx));

        emit(&id("first"), CallState::Active);
        wait_until(cx, |cx| status(cx).as_deref() == Some("0:00"));
        assert!(call(cx).is_some_and(|call| call == first));
        cx.executor().advance_clock(Duration::from_secs(61));
        assert_eq!(status(cx).as_deref(), Some("1:01"));
        assert!(shows(window, "call-hangup", cx));
        assert!(!shows(window, "call-answer", cx));

        emit(&id("first"), CallState::Ended);
        wait_until(cx, |cx| status(cx).as_deref() == Some("Call ended"));
        cx.executor().advance_clock(END_DISPLAY);
        assert!(!shows(window, "call-overlay", cx));

        // A new call starts afresh; a call ending does not remove the next one.
        emit(&id("second"), CallState::Ringing);
        wait_until(cx, |cx| status(cx).as_deref() == Some("Calling..."));
        let second = call(cx).expect("the call");
        assert!(second.read_with(cx, |call, _| call.error().is_none()));
        assert!(shows(window, "call-cancel", cx));
        emit(&id("second"), CallState::Failed);
        wait_until(cx, |cx| status(cx).as_deref() == Some("Call failed"));
        emit(&id("third"), CallState::Incoming);
        wait_until(cx, |cx| status(cx).as_deref() == Some("Incoming call"));
        cx.executor().advance_clock(END_DISPLAY);
        assert!(shows(window, "call-overlay", cx));
    }

    /// A call keeps the microphone recording off screen from its start (placed, or
    /// answered) until it ends; an incoming call does not until it is answered.
    #[gpui_kit::test]
    fn a_call_keeps_the_microphone_until_it_ends(cx: &mut TestAppContext) {
        use crate::background::tests::{RECORDING, record_how};
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let asked = record_how(cx);
        let (_window, app) = open(cx, node.take_events());
        let peer = pk("peer");
        let emit = |call_id: &Id, state: CallState| {
            node.emit(AppEvent::CallState(CallEvent {
                call_id: call_id.clone(),
                peer_pubkey: peer.clone(),
                state,
            }))
        };
        let shown = |state: CallState, cx: &mut TestAppContext| {
            app.read_with(cx, |app, _| app.call())
                .is_some_and(|call| call.read_with(cx, |call, _| call.state == state))
        };

        emit(&id("answered"), CallState::Incoming);
        wait_until(cx, |cx| shown(CallState::Incoming, cx));
        assert!(asked.borrow().is_empty());
        emit(&id("answered"), CallState::Active);
        wait_until(cx, |cx| shown(CallState::Active, cx));
        assert_eq!(*asked.borrow(), [RECORDING]);
        emit(&id("answered"), CallState::Ended);
        wait_until(cx, |cx| shown(CallState::Ended, cx));
        assert_eq!(*asked.borrow(), [RECORDING, None]);

        asked.borrow_mut().clear();
        emit(&id("placed"), CallState::Ringing);
        wait_until(cx, |cx| shown(CallState::Ringing, cx));
        emit(&id("placed"), CallState::Active);
        wait_until(cx, |cx| shown(CallState::Active, cx));
        emit(&id("placed"), CallState::Failed);
        wait_until(cx, |cx| shown(CallState::Failed, cx));
        assert_eq!(*asked.borrow(), [RECORDING, None]);
    }
}
