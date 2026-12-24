//! The stage page: its landing and its room.

use super::model::*;
use crate::align::AlignLabel;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::post::avatar;
use crate::scale::ScaledAvatar;
use crate::translate::{tr, tr_key, tr_n};
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, ClipboardItem, Context, Entity, FontWeight, IntoElement, ParentElement,
    Rems, Render, ScrollHandle, SharedString, Styled, Subscription, Task, TestSupportExt, Window,
    div, prelude::*, px, relative, rems,
};
use node::api;
use node::error::CmdResult;
use node::types::{StageParticipant, StageState};
use protocol::{Pubkey, StageRole, truncate_chars};
use std::collections::HashMap;
use std::time::Duration;

pub(super) const MAX_NAME_CHARS: usize = 64;
/// How long a failed command's message stays in the room.
pub(super) const TOAST_DURATION: Duration = Duration::from_secs(4);
/// Below this window width the room shows the chat under the participants instead of
/// beside them, and the reactions on a row of their own.
pub(super) const ROOM_NARROW_WIDTH: Rems = rems(40.);

pub(super) const QUICK_REACTIONS: [&str; 6] = [
    "\u{1F44F}",
    "\u{2764}\u{FE0F}",
    "\u{1F525}",
    "\u{1F602}",
    "\u{1F4AF}",
    "\u{1F389}",
];

/// The name of `pubkey` from its stored profile, else its short id.
pub(super) fn name_of(pubkey: &Pubkey, cache: &Cache) -> String {
    let name = cache.display_name(pubkey);
    truncate_chars(&name, MAX_NAME_CHARS).to_string()
}

/// The stage page: creating or joining a stage, or the room of the stage the user is in.
pub struct StageView {
    pub(super) model: Entity<StageModel>,
    pub(super) cache: Entity<Cache>,
    pub(super) title: Entity<InputState>,
    pub(super) ticket: Entity<InputState>,
    pub(super) chat: Entity<InputState>,
    /// The scroll of the chat, which follows new messages while it shows the newest.
    pub(super) chat_scroll: ScrollHandle,
    /// The id of the newest chat message when the model last changed. The chat keeps
    /// the newest 200 messages, so their count stops growing.
    pub(super) chat_newest: Option<u64>,
    /// The ticket of the stage the user created, to share.
    pub(super) created_ticket: Option<String>,
    pub(super) error: Option<SharedString>,
    pub(super) busy: bool,
    /// The participant whose actions are shown.
    pub(super) selected: Option<Pubkey>,
    pub(super) confirming_ban: bool,
    pub(super) toast: Option<SharedString>,
    pub(super) _toast_reset: Option<Task<()>>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl StageView {
    pub fn new(
        model: Entity<StageModel>,
        cache: Entity<Cache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Stage title")));
        let ticket =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Paste invite ticket")));
        let chat = cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Chat...")));
        let subscriptions =
            vec![
                cx.observe(&model, |this, model, cx| {
                    this.follow_chat(model.read(cx).chat.last().map(|m| m.id));
                    // The actions of a participant who left are closed.
                    let present = this.selected.as_ref().is_none_or(|selected| {
                        model.read(cx).stage.as_ref().is_some_and(|stage| {
                            stage.participants.iter().any(|p| p.pubkey == *selected)
                        })
                    });
                    if !present {
                        this.selected = None;
                    }
                    cx.notify();
                }),
                cx.observe(&cache, |_, _, cx| cx.notify()),
                cx.subscribe_in(&title, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => this.create(window, cx),
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    }
                }),
                cx.subscribe_in(
                    &ticket,
                    window,
                    |this, _, event: &InputEvent, window, cx| match event {
                        InputEvent::PressEnter { .. } => this.join(window, cx),
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    },
                ),
                cx.subscribe_in(
                    &chat,
                    window,
                    |this, _, event: &InputEvent, window, cx| match event {
                        InputEvent::PressEnter { .. } => this.send_chat(window, cx),
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    },
                ),
            ];
        Self {
            model,
            cache,
            title,
            ticket,
            chat,
            chat_scroll: ScrollHandle::new(),
            chat_newest: None,
            created_ticket: None,
            error: None,
            busy: false,
            selected: None,
            confirming_ban: false,
            toast: None,
            _toast_reset: None,
            _subscriptions: subscriptions,
        }
    }

    /// Fill the join field with `ticket`; joining still takes a click.
    pub fn set_ticket(&mut self, ticket: String, window: &mut Window, cx: &mut Context<Self>) {
        self.ticket
            .update(cx, |input, cx| input.set_value(ticket, window, cx));
    }

    pub(super) fn show_toast(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.toast = Some(text);
        self._toast_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Run a command of the room; a failure is shown as `failure` with its `{error}`.
    pub(super) fn run<T: 'static>(
        &mut self,
        failure: &'static str,
        task: Task<CmdResult<T>>,
        done: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = &result {
                    log::warn!("{}", failure.replace("{error}", &e.to_string()));
                    this.show_toast(
                        crate::translate::format(
                            failure,
                            &[("error", e as &dyn std::fmt::Display)],
                        ),
                        cx,
                    );
                }
                done(this, result.is_ok(), cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_string();
        if title.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let task = self.model.update(cx, |model, cx| model.create(title, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(ticket) => {
                        this.created_ticket = Some(ticket);
                        this.title
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Err(e) => this.error = Some(e.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ticket = self.ticket.read(cx).value().trim().to_string();
        if ticket.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let task = self.model.update(cx, |model, cx| model.join(ticket, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.ticket
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.created_ticket = None;
                    }
                    Err(e) => this.error = Some(e.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn exit(&mut self, end: bool, cx: &mut Context<Self>) {
        let task = self.model.update(cx, |model, cx| model.exit(end, cx));
        let failure = if end {
            tr_key!("Failed to end the stage: {error}")
        } else {
            tr_key!("Failed to leave the stage: {error}")
        };
        self.run(
            failure,
            task,
            |this, ok, _| {
                if ok {
                    this.created_ticket = None;
                }
            },
            cx,
        );
    }

    /// The chat's newest message is `newest`: if a new one came while it showed the
    /// newest, or it showed none yet, keep showing the newest. One who scrolled up to read
    /// is left where they are.
    fn follow_chat(&mut self, newest: Option<u64>) {
        if newest.is_some() && newest != self.chat_newest {
            let (offset, max) = (self.chat_scroll.offset(), self.chat_scroll.max_offset());
            if -offset.y >= max.y - px(2.) {
                self.chat_scroll.scroll_to_bottom();
            }
        }
        self.chat_newest = newest;
    }

    pub(super) fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.chat.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.chat
            .update(cx, |input, cx| input.set_value("", window, cx));
        let sent = text.clone();
        let task =
            Node::global(cx).call(|state| async move { api::stage_send_chat(&state, sent).await });
        let task = cx.background_spawn(task);
        let chat = self.chat.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(e) = result {
                    this.show_toast(tr!("Message not sent: {error}", error = e), cx);
                    // The text is put back unless the user typed something meanwhile.
                    if chat.read(cx).value().is_empty() {
                        chat.update(cx, |input, cx| input.set_value(text, window, cx));
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn send_reaction(&mut self, emoji: &'static str, cx: &mut Context<Self>) {
        let task = Node::global(cx)
            .call(move |state| async move { api::stage_send_reaction(&state, emoji.into()).await });
        let task = cx.background_spawn(task);
        self.run(
            tr_key!("Reaction not sent: {error}"),
            task,
            |_, _, _| {},
            cx,
        );
    }

    /// Run a host or co-host command for `pubkey`, then close its actions.
    pub(super) fn moderate(
        &mut self,
        failure: &'static str,
        command: fn(
            std::sync::Arc<node::AppState>,
            Pubkey,
        ) -> futures_lite::future::Boxed<CmdResult<()>>,
        pubkey: Pubkey,
        cx: &mut Context<Self>,
    ) {
        let task = Node::global(cx).call(move |state| command(state, pubkey));
        let task = cx.background_spawn(task);
        self.run(
            failure,
            task,
            |this, _, _| {
                this.selected = None;
                this.confirming_ban = false;
            },
            cx,
        );
    }

    pub(super) fn select(&mut self, pubkey: &Pubkey, cx: &mut Context<Self>) {
        self.confirming_ban = false;
        self.selected = if self.selected.as_ref() == Some(pubkey) {
            None
        } else {
            Some(pubkey.clone())
        };
        cx.notify();
    }

    pub(super) fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_toast(tr!("Copied"), cx);
    }

    pub(super) fn landing(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, danger, muted, mono) = (
            theme.border,
            theme.danger,
            theme.muted_foreground,
            theme.mono_font_family.clone(),
        );
        let error = self
            .error
            .clone()
            .or_else(|| self.model.read(cx).notice.clone());
        let card = |heading: SharedString| {
            v_flex()
                .flex_1()
                .min_w(rems(13.75))
                .gap_2()
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(heading))
        };
        let title_empty = self.title.read(cx).value().trim().is_empty();
        let ticket_empty = self.ticket.read(cx).value().trim().is_empty();
        v_flex()
            .gap_4()
            .p_6()
            .max_w(rems(40.))
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::BOLD)
                    .child(tr!("Stage")),
            )
            .child(
                div()
                    .text_color(muted)
                    .child(tr!("Live audio rooms for your community")),
            )
            .when_some(error, |page, error| {
                page.child(
                    div()
                        .id("stage-error")
                        .test_support()
                        .text_sm()
                        .text_color(danger)
                        .child(error),
                )
            })
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .items_start()
                    .child(
                        card(tr!("Create a Stage"))
                            .child(Input::new(&self.title).disabled(self.busy))
                            .child(
                                Button::new("create-stage")
                                    .label(if self.busy {
                                        tr!("Creating...")
                                    } else {
                                        tr!("Create Stage")
                                    })
                                    .primary()
                                    .disabled(self.busy || title_empty)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.create(window, cx)),
                                    ),
                            ),
                    )
                    .child(
                        card(tr!("Join a Stage"))
                            .child(Input::new(&self.ticket).disabled(self.busy))
                            .child(
                                Button::new("join-stage")
                                    .label(if self.busy {
                                        tr!("Joining...")
                                    } else {
                                        tr!("Join Stage")
                                    })
                                    .primary()
                                    .disabled(self.busy || ticket_empty)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.join(window, cx)),
                                    ),
                            ),
                    ),
            )
            .when_some(self.created_ticket.clone(), |page, ticket| {
                page.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child(tr!("Share this invite ticket:")),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .id("created-ticket")
                                        .test_support()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .font_family(mono.clone())
                                        .child(ticket.clone()),
                                )
                                .child(
                                    Button::new("copy-ticket")
                                        .label(tr!("Copy"))
                                        .small()
                                        .outline()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy(ticket.clone(), cx)
                                        })),
                                ),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn speaker_card(
        &self,
        participant: &StageParticipant,
        me: &Pubkey,
        name: String,
        picture: Avatar,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (accent, border, danger, muted, foreground) = (
            theme.primary,
            theme.border,
            theme.danger,
            theme.muted_foreground,
            theme.foreground,
        );
        let pubkey = participant.pubkey.clone();
        let silent = participant.self_muted || participant.host_muted;
        let pip = match participant.role {
            StageRole::Host => Some(tr!("H")),
            StageRole::CoHost => Some(tr!("C")),
            _ => None,
        };
        v_flex()
            .id(SharedString::from(format!(
                "speaker-{}",
                participant.pubkey
            )))
            .test_support()
            .w(rems(6.))
            .gap_1()
            .p_2()
            .items_center()
            .rounded_lg()
            .border_1()
            .border_color(if participant.pubkey == me {
                accent
            } else {
                border
            })
            .cursor_pointer()
            .child(picture.scaled(Size::Large))
            .child(
                h_flex()
                    .gap_1()
                    .when_some(pip, |row, pip| {
                        row.child(div().text_xs().text_color(accent).child(pip))
                    })
                    .when(silent, |row| {
                        row.child(
                            div()
                                .id(SharedString::from(format!("muted-{}", participant.pubkey)))
                                .test_support()
                                .text_xs()
                                .text_color(danger)
                                .child(tr!("muted")),
                        )
                    }),
            )
            .child(
                Label::new(name)
                    .max_w_full()
                    .truncate()
                    .text_sm()
                    .text_color(if silent { muted } else { foreground }),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.select(&pubkey, cx)))
            .into_any_element()
    }

    pub(super) fn room(
        &self,
        stage: &StageState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let narrow = window.viewport_size().width < ROOM_NARROW_WIDTH.to_pixels(window.rem_size());
        let model = self.model.read(cx);
        let theme = cx.theme();
        let (border, danger, muted, warning_color, accent) = (
            theme.border,
            theme.danger,
            theme.muted_foreground,
            theme.warning,
            theme.primary,
        );
        let warning = model.warning.clone();
        let host_muted = model.host_muted();
        let reactions: Vec<(u64, String, f32)> = model
            .reactions
            .iter()
            .map(|r| (r.id, r.emoji.clone(), r.x))
            .collect();
        let cache = self.cache.read(cx);
        let names: HashMap<Pubkey, String> = stage
            .participants
            .iter()
            .map(|p| (p.pubkey.clone(), name_of(&p.pubkey, cache)))
            .collect();
        let chat: Vec<(u64, String, String)> = model
            .chat
            .iter()
            .map(|m| (m.id, name_of(&m.pubkey, cache), m.text.clone()))
            .collect();
        let is_host = stage.my_role == StageRole::Host;
        let is_co_host = matches!(stage.my_role, StageRole::Host | StageRole::CoHost);
        let speaking = can_speak(stage.my_role);
        let me = stage.my_pubkey.clone();
        let speakers: Vec<&StageParticipant> = stage
            .participants
            .iter()
            .filter(|p| can_speak(p.role))
            .collect();
        let listeners: Vec<&StageParticipant> = stage
            .participants
            .iter()
            .filter(|p| p.role == StageRole::Listener)
            .collect();
        let hands: Vec<&StageParticipant> = listeners
            .iter()
            .copied()
            .filter(|p| p.hand_raised)
            .collect();
        let picture =
            |p: &StageParticipant| avatar(cache, &p.pubkey).name(names[&p.pubkey].clone());
        let speaker_pictures: Vec<Avatar> = speakers.iter().map(|p| picture(p)).collect();
        let hand_pictures: Vec<Avatar> = hands.iter().map(|p| picture(p)).collect();
        let count = stage.participants.len();
        let section = |label: SharedString| {
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted)
                .child(label)
        };

        let header =
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().size_2().rounded_full().bg(danger))
                        .child(
                            div()
                                .id("stage-title")
                                .test_support()
                                .text_xl()
                                .font_weight(FontWeight::BOLD)
                                .child(stage.title.clone()),
                        )
                        .when_some(stage.ticket.clone().filter(|_| is_host), |row, ticket| {
                            row.child(
                                Button::new("stage-invite")
                                    .label(tr!("Invite"))
                                    .xsmall()
                                    .outline()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy(ticket.clone(), cx)
                                    })),
                            )
                        }),
                )
                .child(
                    div()
                        .id("stage-meta")
                        .test_support()
                        .text_sm()
                        .text_color(muted)
                        .child(tr_n!(
                            "{n} participant · {role}",
                            "{n} participants · {role}",
                            n = count,
                            role = role_label(stage.my_role)
                        )),
                )
                .when(stage.relaying, |header| {
                    header.child(
                        div()
                            .id("stage-relaying")
                            .test_support()
                            .text_xs()
                            .text_color(muted)
                            .child(tr!(
                                "Your device passes the stage audio on to listeners the host \
                                 has no room for."
                            )),
                    )
                });

        let speaker_cards: Vec<_> = speakers
            .iter()
            .zip(speaker_pictures)
            .map(|(p, picture)| self.speaker_card(p, &me, names[&p.pubkey].clone(), picture, cx))
            .collect();
        let mut main = v_flex()
            .flex_1()
            .min_w_0()
            .gap_4()
            .child(section(tr!("On Stage ({count})", count = speakers.len())))
            .child(h_flex().gap_2().flex_wrap().children(speaker_cards));
        if !hands.is_empty() {
            main =
                main.child(section(tr!("Raised Hands ({count})", count = hands.len())))
                    .child(
                        v_flex()
                            .gap_1()
                            .children(hands.iter().zip(hand_pictures).map(|(p, picture)| {
                                let pubkey = p.pubkey.clone();
                                h_flex()
                                    .id(SharedString::from(format!("raised-{}", p.pubkey)))
                                    .test_support()
                                    .gap_2()
                                    .items_center()
                                    .child(picture.scaled(Size::Small).flex_shrink_0())
                                    .child(
                                        Label::new(names[&p.pubkey].clone())
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm(),
                                    )
                                    .when(is_co_host, |row| {
                                        row.child(
                                            Button::new(SharedString::from(format!(
                                                "promote-hand-{}",
                                                p.pubkey
                                            )))
                                            .label(tr!("Promote"))
                                            .xsmall()
                                            .primary()
                                            .flex_shrink_0()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.moderate(
                                                    tr_key!("Promote failed: {error}"),
                                                    |state, pubkey| {
                                                        Box::pin(async move {
                                                            api::stage_promote_speaker(
                                                                &state, pubkey,
                                                            )
                                                            .await
                                                        })
                                                    },
                                                    pubkey.clone(),
                                                    cx,
                                                )
                                            })),
                                        )
                                    })
                            })),
                    );
        }
        if !listeners.is_empty() {
            main = main
                .child(section(tr!("Listeners ({count})", count = listeners.len())))
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .children(listeners.iter().map(|p| {
                            let pubkey = p.pubkey.clone();
                            h_flex()
                                .id(SharedString::from(format!("listener-{}", p.pubkey)))
                                .test_support()
                                .max_w_full()
                                .gap_1()
                                .px_2()
                                .py_1()
                                .items_center()
                                .rounded_md()
                                .border_1()
                                .border_color(border)
                                .cursor_pointer()
                                .child(
                                    Label::new(names[&p.pubkey].clone())
                                        .min_w_0()
                                        .truncate()
                                        .text_sm(),
                                )
                                .when(p.hand_raised, |row| {
                                    row.child(
                                        div()
                                            .id(SharedString::from(format!("hand-{}", p.pubkey)))
                                            .test_support()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(accent)
                                            .child(tr!("hand")),
                                    )
                                })
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.select(&pubkey, cx)),
                                )
                        })),
                );
        }

        let chat_empty = self.chat.read(cx).value().trim().is_empty();
        let messages: Vec<AnyElement> = if chat.is_empty() {
            vec![
                div()
                    .id("chat-empty")
                    .test_support()
                    .text_sm()
                    .text_color(muted)
                    .child(tr!("No messages yet"))
                    .into_any_element(),
            ]
        } else {
            chat.into_iter()
                .map(|(id, name, text)| {
                    div()
                        .id(SharedString::from(format!("chat-{id}")))
                        .test_support()
                        .text_sm()
                        .child(
                            h_flex()
                                .gap_1()
                                .flex_wrap()
                                .child(Label::new(name).font_weight(FontWeight::SEMIBOLD))
                                .child(text),
                        )
                        .into_any_element()
                })
                .collect()
        };
        let chat_panel = v_flex()
            .id("stage-chat-panel")
            .test_support()
            .map(|panel| {
                if narrow {
                    panel.w_full()
                } else {
                    panel.w(rems(16.25))
                }
            })
            .flex_none()
            .gap_2()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .child(
                v_flex()
                    .id("stage-chat")
                    .test_support()
                    .flex_1()
                    .map(|list| {
                        if narrow {
                            list.min_h(rems(3.)).max_h(rems(8.))
                        } else {
                            list.min_h(rems(10.)).max_h(rems(22.5))
                        }
                    })
                    .gap_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.chat_scroll)
                    .children(messages),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.chat)))
                    .child(
                        Button::new("chat-send")
                            .label(tr!("Send"))
                            .small()
                            .disabled(chat_empty)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.send_chat(window, cx)),
                            ),
                    ),
            );

        let voice = if speaking {
            if host_muted {
                Button::new("stage-muted-by-host")
                    .label(tr!("Muted by host"))
                    .outline()
                    .disabled(true)
            } else {
                Button::new("stage-mute")
                    .label(if stage.self_muted {
                        tr!("Unmute")
                    } else {
                        tr!("Mute")
                    })
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let task = this.model.update(cx, |model, cx| model.toggle_mute(cx));
                        this.run(
                            tr_key!("Failed to change mute state: {error}"),
                            task,
                            |_, _, _| {},
                            cx,
                        );
                    }))
            }
        } else {
            Button::new("stage-hand")
                .label(if stage.hand_raised {
                    tr!("Lower Hand")
                } else {
                    tr!("Raise Hand")
                })
                .outline()
                .on_click(cx.listener(|this, _, _, cx| {
                    let task = this.model.update(cx, |model, cx| model.toggle_hand(cx));
                    this.run(
                        tr_key!("Failed to change hand state: {error}"),
                        task,
                        |_, _, _| {},
                        cx,
                    );
                }))
        };
        let reaction_buttons = h_flex().flex_1().justify_center().gap_1().children(
            QUICK_REACTIONS.iter().enumerate().map(|(ix, emoji)| {
                Button::new(SharedString::from(format!("reaction-{ix}")))
                    .label(*emoji)
                    .ghost()
                    .small()
                    .on_click(cx.listener(move |this, _, _, cx| this.send_reaction(emoji, cx)))
            }),
        );
        let exit = if is_host {
            Button::new("stage-end")
                .label(tr!("End Stage"))
                .danger()
                .on_click(cx.listener(|this, _, _, cx| this.exit(true, cx)))
        } else {
            Button::new("stage-leave")
                .label(tr!("Leave"))
                .danger()
                .on_click(cx.listener(|this, _, _, cx| this.exit(false, cx)))
        };
        let controls = if narrow {
            v_flex()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(border)
                .child(reaction_buttons)
                .child(h_flex().justify_between().child(voice).child(exit))
        } else {
            h_flex()
                .gap_2()
                .pt_2()
                .items_center()
                .border_t_1()
                .border_color(border)
                .child(voice)
                .child(reaction_buttons)
                .child(exit)
        };

        let actions = self
            .selected
            .as_ref()
            .filter(|_| is_co_host)
            .and_then(|selected| {
                stage
                    .participants
                    .iter()
                    .find(|p| p.pubkey == *selected && p.pubkey != me)
            })
            .map(|target| self.actions(target, names[&target.pubkey].clone(), cx));
        let participants = div()
            .id("stage-room")
            .test_support()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(!narrow, |room| room.h_full())
            .overflow_y_scroll()
            .child(main);
        let body = if narrow {
            v_flex()
                .flex_1()
                .min_h_0()
                .gap_3()
                .child(participants)
                .child(chat_panel)
        } else {
            h_flex()
                .flex_1()
                .min_h_0()
                .gap_4()
                .items_start()
                .child(participants)
                .child(chat_panel)
        };
        let floating = reactions.into_iter().map(|(id, emoji, x)| {
            div()
                .id(SharedString::from(format!("floating-{id}")))
                .test_support()
                .absolute()
                .bottom(rems(4.5))
                .left(relative(x))
                .text_2xl()
                .child(emoji)
        });

        v_flex()
            .relative()
            .size_full()
            .gap_3()
            .p_4()
            .child(header)
            .when_some(warning, |room, warning| {
                room.child(
                    div()
                        .id("stage-warning")
                        .test_support()
                        .text_sm()
                        .text_color(warning_color)
                        .child(warning),
                )
            })
            .child(body)
            .when_some(self.toast.clone(), |room, toast| {
                room.child(
                    div()
                        .id("stage-toast")
                        .test_support()
                        .text_sm()
                        .text_color(muted)
                        .child(toast),
                )
            })
            .child(controls)
            .children(actions)
            .children(floating)
            .into_any_element()
    }

    /// A host's or co-host's actions for `target`.
    pub(super) fn actions(
        &self,
        target: &StageParticipant,
        name: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (background, border) = (theme.background, theme.border);
        let pubkey = target.pubkey.clone();
        let action = |id: &'static str,
                      label: SharedString,
                      failure: &'static str,
                      command: fn(
            std::sync::Arc<node::AppState>,
            Pubkey,
        ) -> futures_lite::future::Boxed<CmdResult<()>>,
                      cx: &mut Context<Self>| {
            let pubkey = pubkey.clone();
            Button::new(id)
                .label(label)
                .small()
                .ghost()
                .w_full()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.moderate(failure, command, pubkey.clone(), cx)
                }))
        };
        let speaks = matches!(target.role, StageRole::Speaker | StageRole::CoHost);
        let mut list = v_flex().gap_1();
        match target.role {
            StageRole::Listener => {
                list = list.child(action(
                    "action-promote",
                    tr!("Promote to Speaker"),
                    tr_key!("Promote failed: {error}"),
                    |state, pubkey| {
                        Box::pin(async move { api::stage_promote_speaker(&state, pubkey).await })
                    },
                    cx,
                ));
            }
            StageRole::Speaker => {
                list = list.child(action(
                    "action-demote",
                    tr!("Demote to Listener"),
                    tr_key!("Demote failed: {error}"),
                    |state, pubkey| {
                        Box::pin(async move { api::stage_demote_speaker(&state, pubkey).await })
                    },
                    cx,
                ));
            }
            _ => {}
        }
        if speaks {
            list = list.child(if target.host_muted {
                Button::new("action-mute")
                    .label(tr!("Muted by host"))
                    .small()
                    .ghost()
                    .w_full()
                    .disabled(true)
            } else {
                action(
                    "action-mute",
                    tr!("Mute microphone"),
                    tr_key!("Mute failed: {error}"),
                    |state, pubkey| {
                        Box::pin(async move { api::stage_mute_speaker(&state, pubkey).await })
                    },
                    cx,
                )
            });
        }
        if target.role != StageRole::Host {
            list = list.child(
                action(
                    "action-kick",
                    tr!("Remove from stage"),
                    tr_key!("Kick failed: {error}"),
                    |state, pubkey| Box::pin(async move { api::stage_kick(&state, pubkey).await }),
                    cx,
                )
                .danger(),
            );
            list = list.child(if self.confirming_ban {
                action(
                    "action-ban-confirm",
                    tr!("Confirm ban: cannot rejoin this stage"),
                    tr_key!("Ban failed: {error}"),
                    |state, pubkey| Box::pin(async move { api::stage_ban(&state, pubkey).await }),
                    cx,
                )
                .danger()
            } else {
                Button::new("action-ban")
                    .label(tr!("Ban from stage"))
                    .small()
                    .ghost()
                    .w_full()
                    .danger()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirming_ban = true;
                        cx.notify();
                    }))
            });
        }
        v_flex()
            .id("participant-actions")
            .test_support()
            .absolute()
            .top(rems(6.))
            .left_0()
            .right_0()
            .mx_auto()
            .w(rems(17.5))
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(background)
            .occlude()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        Label::new(name)
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Button::new("action-close")
                            .label(tr!("Close"))
                            .ghost()
                            .label_at_end(Size::XSmall)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    #[cfg(test)]
    pub fn ticket_input(&self) -> &Entity<InputState> {
        &self.ticket
    }
}

impl Render for StageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.model.read(cx).stage.clone() {
            Some(stage) => self.room(&stage, window, cx),
            None => div()
                .id("stage-landing")
                .test_support()
                .size_full()
                .overflow_y_scroll()
                .child(self.landing(cx))
                .into_any_element(),
        }
    }
}
