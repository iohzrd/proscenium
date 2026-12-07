//! Stages: the state of the stage the user is in and the stages followed users announce,
//! the stage page with its landing and its room, the indicator shown on other pages and
//! the live stage cards.

use crate::align::AlignLabel;
use crate::app::open_stage;
use crate::cache::Cache;
use crate::microphone;
use crate::node::Node;
use crate::post::avatar;
use crate::scale::ScaledAvatar;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, FontWeight, IntoElement,
    ParentElement, Rems, Render, SharedString, Styled, Subscription, Task, TestSupportExt, Window,
    div, prelude::*, relative, rems,
};
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_core::types::{StageEvent, StageParticipant, StageState};
use proscenium_types::{StageRole, now_millis, truncate_chars};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const MAX_CHAT_MESSAGES: usize = 200;
const MAX_CHAT_CHARS: usize = 500;
const MAX_REACTIONS: usize = 30;
const MAX_REACTION_CHARS: usize = 16;
const MAX_NAME_CHARS: usize = 64;
const REACTION_LIFETIME: Duration = Duration::from_secs(2);
/// A Public host repeats its announcement every 30 s on gossip and any other host pushes
/// it every 90 s; an announcement not repeated within this time is removed.
pub const ANNOUNCEMENT_TTL: Duration = Duration::from_secs(120);
const ANNOUNCEMENT_SWEEP: Duration = Duration::from_secs(15);
const MAX_LIVE_STAGES: usize = 50;
/// Ended stages remembered, so that an announcement arriving after the end does not show
/// the stage again.
const MAX_ENDED_STAGES: usize = 200;
/// How long a failed command's message stays in the room.
const TOAST_DURATION: Duration = Duration::from_secs(4);
/// Below this window width the room shows the chat under the participants instead of
/// beside them, and the reactions on a row of their own.
const ROOM_NARROW_WIDTH: Rems = rems(40.);

pub const QUICK_REACTIONS: [&str; 6] = [
    "\u{1F44F}",
    "\u{2764}\u{FE0F}",
    "\u{1F525}",
    "\u{1F602}",
    "\u{1F4AF}",
    "\u{1F389}",
];

pub struct ChatMessage {
    id: u64,
    /// The sender, named when the message is drawn, so a profile loaded later applies.
    pubkey: String,
    text: String,
}

pub struct Reaction {
    id: u64,
    emoji: String,
    /// Horizontal position, as a fraction of the room's width.
    x: f32,
}

/// A stage a followed user announced.
#[derive(Clone)]
pub struct LiveStage {
    pub stage_id: String,
    pub title: String,
    pub ticket: String,
    pub host_pubkey: String,
    /// Unix ms.
    pub started_at: u64,
    seen_at: Instant,
}

/// The name of `pubkey` from its stored profile, else its short id.
fn name_of(pubkey: &str, cache: &Cache) -> String {
    let name = cache.display_name(pubkey);
    truncate_chars(&name, MAX_NAME_CHARS).to_string()
}

fn participant_mut<'a>(
    stage: &'a mut StageState,
    pubkey: &str,
) -> Option<&'a mut StageParticipant> {
    stage.participants.iter_mut().find(|p| p.pubkey == pubkey)
}

fn set_hand(stage: &mut StageState, pubkey: &str, raised: bool) {
    if let Some(participant) = participant_mut(stage, pubkey) {
        participant.hand_raised = raised;
    }
    if pubkey == stage.my_pubkey {
        stage.hand_raised = raised;
    }
}

fn can_speak(role: StageRole) -> bool {
    matches!(
        role,
        StageRole::Host | StageRole::CoHost | StageRole::Speaker
    )
}

/// The stage the user is in, its chat and reactions, and the stages followed users
/// announce. The app keeps it current from the node's events on every page.
pub struct StageModel {
    /// Loads the profiles of participants, chat senders and announcing hosts.
    cache: Entity<Cache>,
    stage: Option<StageState>,
    chat: Vec<ChatMessage>,
    reactions: Vec<Reaction>,
    /// Why the last stage was left without the user asking; cleared by the next stage.
    notice: Option<SharedString>,
    /// A problem of the current stage; cleared when it is left.
    warning: Option<SharedString>,
    next_id: u64,
    /// A leave or end the user asked for is under way.
    leaving: bool,
    /// In the order they were first announced.
    live: Vec<LiveStage>,
    ended: VecDeque<String>,
    _sweep: Task<()>,
    _reaction_timers: Vec<Task<()>>,
}

impl StageModel {
    pub fn new(cache: Entity<Cache>, cx: &mut Context<Self>) -> Self {
        let sweep = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ANNOUNCEMENT_SWEEP).await;
                if this.update(cx, |this, cx| this.remove_expired(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            cache,
            stage: None,
            chat: Vec::new(),
            reactions: Vec::new(),
            notice: None,
            warning: None,
            next_id: 0,
            leaving: false,
            live: Vec::new(),
            ended: VecDeque::new(),
            _sweep: sweep,
            _reaction_timers: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn stage(&self) -> Option<&StageState> {
        self.stage.as_ref()
    }

    #[cfg(test)]
    pub fn live(&self) -> &[LiveStage] {
        &self.live
    }

    fn me(&self) -> Option<&StageParticipant> {
        let stage = self.stage.as_ref()?;
        stage
            .participants
            .iter()
            .find(|participant| participant.pubkey == stage.my_pubkey)
    }

    /// A host or co-host muted the user.
    fn host_muted(&self) -> bool {
        self.me().is_some_and(|me| me.host_muted)
    }

    fn clear(&mut self) {
        self.stage = None;
        self.chat.clear();
        self.reactions.clear();
        self._reaction_timers.clear();
        self.warning = None;
    }

    /// Load the stored profiles of `pubkeys` not loaded before.
    fn load_profiles(&self, pubkeys: impl IntoIterator<Item = String>, cx: &mut Context<Self>) {
        self.cache
            .update(cx, |cache, cx| cache.load_profiles(pubkeys, cx));
    }

    /// Load the stored profiles of the participants of the current stage.
    fn load_participants(&self, cx: &mut Context<Self>) {
        if let Some(stage) = &self.stage {
            let pubkeys: Vec<String> = stage
                .participants
                .iter()
                .map(|p| p.pubkey.clone())
                .collect();
            self.load_profiles(pubkeys, cx);
        }
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn add_reaction(&mut self, emoji: &str, cx: &mut Context<Self>) {
        let id = self.next_id();
        let x = 0.2 + rand::random::<f32>() * 0.6;
        self.reactions.push(Reaction {
            id,
            emoji: truncate_chars(emoji, MAX_REACTION_CHARS).to_string(),
            x,
        });
        if self.reactions.len() > MAX_REACTIONS {
            self.reactions.remove(0);
        }
        // A timer dropped with its evicted reaction has nothing left to remove.
        if self._reaction_timers.len() >= MAX_REACTIONS {
            drop(self._reaction_timers.remove(0));
        }
        self._reaction_timers.push(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REACTION_LIFETIME).await;
            let _ = this.update(cx, |this, cx| {
                this.reactions.retain(|reaction| reaction.id != id);
                cx.notify();
            });
        }));
    }

    pub fn apply(&mut self, event: StageEvent, cx: &mut Context<Self>) {
        cx.notify();
        if let StageEvent::StateSnapshot(snapshot) = event {
            if self
                .stage
                .as_ref()
                .is_some_and(|stage| stage.stage_id != snapshot.stage_id)
            {
                self.chat.clear();
                self.reactions.clear();
            }
            self.stage = Some(snapshot);
            self.notice = None;
            self.load_participants(cx);
            return;
        }
        let Some(stage) = self.stage.as_mut() else {
            return;
        };
        match event {
            StageEvent::StateSnapshot(_) => {}
            StageEvent::ParticipantJoined { pubkey, role } => {
                if participant_mut(stage, &pubkey).is_none() {
                    stage.participants.push(StageParticipant {
                        pubkey: pubkey.clone(),
                        role,
                        hand_raised: false,
                        self_muted: false,
                        host_muted: false,
                    });
                }
                self.load_profiles([pubkey], cx);
            }
            StageEvent::ParticipantLeft { pubkey } => {
                stage.participants.retain(|p| p.pubkey != pubkey);
            }
            StageEvent::RoleChanged { pubkey, role } => {
                if let Some(p) = participant_mut(stage, &pubkey) {
                    p.role = role;
                }
                if pubkey == stage.my_pubkey {
                    stage.my_role = role;
                }
            }
            StageEvent::MuteChanged {
                pubkey,
                self_muted,
                host_muted,
            } => {
                if let Some(p) = participant_mut(stage, &pubkey) {
                    p.self_muted = self_muted;
                    p.host_muted = host_muted;
                }
                if pubkey == stage.my_pubkey {
                    stage.self_muted = self_muted;
                }
            }
            StageEvent::HandRaised { pubkey } => set_hand(stage, &pubkey, true),
            StageEvent::HandLowered { pubkey } => set_hand(stage, &pubkey, false),
            StageEvent::Reaction { emoji, .. } => self.add_reaction(&emoji, cx),
            StageEvent::Chat { pubkey, text } => {
                let id = self.next_id();
                self.load_profiles([pubkey.clone()], cx);
                self.chat.push(ChatMessage {
                    id,
                    pubkey,
                    text: truncate_chars(&text, MAX_CHAT_CHARS).to_string(),
                });
                if self.chat.len() > MAX_CHAT_MESSAGES {
                    self.chat.remove(0);
                }
            }
            StageEvent::Ended { stage_id } => {
                if stage_id == stage.stage_id {
                    if !self.leaving {
                        self.notice = Some("The stage ended.".into());
                    }
                    self.clear();
                }
            }
            StageEvent::Kicked => {
                self.notice = Some("You were removed from the stage.".into());
                self.clear();
            }
            StageEvent::AuthFailed { source, reason } => {
                log::warn!("stage audio authentication failed from {source}: {reason}");
            }
            StageEvent::MicrophoneUnavailable { reason } => {
                self.warning = Some(
                    format!(
                        "Your microphone could not be opened, so the stage does not hear you: \
                         {reason}"
                    )
                    .into(),
                );
            }
        }
    }

    /// Replace the stage with the node's current one.
    pub fn refresh(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let state =
            Node::global(cx).call(|state| async move { api::get_stage_state(&state).await });
        cx.spawn(async move |this, cx| {
            let state = state.await;
            let _ = this.update(cx, |this, cx| {
                match state {
                    Ok(Some(state)) => {
                        this.stage = Some(state);
                        this.load_participants(cx);
                    }
                    Ok(None) => {
                        if this.stage.is_some() {
                            this.clear();
                        }
                    }
                    Err(e) => log::warn!("reading the stage state: {e}"),
                }
                cx.notify();
            });
        })
    }

    /// Run a stage command and then read the stage again.
    fn command<T, F, Fut>(&mut self, op: F, cx: &mut Context<Self>) -> Task<CmdResult<T>>
    where
        T: Send + 'static,
        F: FnOnce(std::sync::Arc<proscenium_core::AppState>) -> Fut + 'static,
        Fut: Future<Output = CmdResult<T>> + Send + 'static,
    {
        let task = Node::global(cx).call(op);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if result.is_ok() {
                let refresh = this.update(cx, |this, cx| {
                    this.notice = None;
                    this.refresh(cx)
                });
                if let Ok(refresh) = refresh {
                    refresh.await;
                }
            }
            result
        })
    }

    /// Create a stage; returns its invite ticket. The host speaks from the start, so the
    /// microphone permission is asked for first.
    pub fn create(&mut self, title: String, cx: &mut Context<Self>) -> Task<CmdResult<String>> {
        self.command(
            |state| async move {
                microphone::ensure_permission().await?;
                api::create_stage(&state, title).await
            },
            cx,
        )
    }

    pub fn join(&mut self, ticket: String, cx: &mut Context<Self>) -> Task<CmdResult<()>> {
        self.command(
            |state| async move { api::join_stage(&state, ticket).await },
            cx,
        )
    }

    /// Leave the stage, or end it as its host. The stage is cleared once the node did,
    /// or when the node reports no stage after a failure; otherwise the error is returned.
    pub fn exit(&mut self, end: bool, cx: &mut Context<Self>) -> Task<CmdResult<()>> {
        self.leaving = true;
        let exit = Node::global(cx).call(move |state| async move {
            if end {
                api::end_stage(&state).await
            } else {
                api::leave_stage(&state).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = exit.await;
            let outcome = match result {
                Ok(()) => {
                    let _ = this.update(cx, |this, cx| {
                        this.clear();
                        cx.notify();
                    });
                    Ok(())
                }
                Err(e) => {
                    if let Ok(refresh) = this.update(cx, |this, cx| this.refresh(cx)) {
                        refresh.await;
                    }
                    let still_in = this
                        .update(cx, |this, _| this.stage.is_some())
                        .unwrap_or(false);
                    if still_in { Err(e) } else { Ok(()) }
                }
            };
            let _ = this.update(cx, |this, _| this.leaving = false);
            outcome
        })
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) -> Task<CmdResult<()>> {
        let toggle =
            Node::global(cx).call(|state| async move { api::stage_toggle_mute(&state).await });
        cx.spawn(async move |this, cx| {
            let muted = toggle.await?;
            let _ = this.update(cx, |this, cx| {
                if let Some(stage) = this.stage.as_mut() {
                    stage.self_muted = muted;
                    let me = stage.my_pubkey.clone();
                    if let Some(p) = participant_mut(stage, &me) {
                        p.self_muted = muted;
                    }
                }
                cx.notify();
            });
            Ok(())
        })
    }

    pub fn toggle_hand(&mut self, cx: &mut Context<Self>) -> Task<CmdResult<()>> {
        let Some(stage) = &self.stage else {
            return Task::ready(Ok(()));
        };
        let raise = !stage.hand_raised;
        let toggle = Node::global(cx).call(move |state| async move {
            if raise {
                // A raised hand asks to speak, and capture starts on promotion.
                microphone::ensure_permission().await?;
                api::stage_raise_hand(&state).await
            } else {
                api::stage_lower_hand(&state).await
            }
        });
        cx.spawn(async move |this, cx| {
            toggle.await?;
            let _ = this.update(cx, |this, cx| {
                if let Some(stage) = this.stage.as_mut() {
                    stage.hand_raised = raise;
                }
                cx.notify();
            });
            Ok(())
        })
    }

    /// A followed user announced a stage; a stage known to have ended is not shown again.
    pub fn record_announcement(&mut self, mut stage: LiveStage, cx: &mut Context<Self>) {
        if self.ended.contains(&stage.stage_id) {
            return;
        }
        self.load_profiles([stage.host_pubkey.clone()], cx);
        stage.seen_at = cx.background_executor().now();
        match self
            .live
            .iter_mut()
            .find(|live| live.stage_id == stage.stage_id)
        {
            Some(live) => *live = stage,
            None => self.live.push(stage),
        }
        if self.live.len() > MAX_LIVE_STAGES
            && let Some(oldest) = self
                .live
                .iter()
                .enumerate()
                .min_by_key(|(_, live)| live.seen_at)
                .map(|(ix, _)| ix)
        {
            self.live.remove(oldest);
        }
        cx.notify();
    }

    pub fn record_end(&mut self, stage_id: String, cx: &mut Context<Self>) {
        self.live.retain(|live| live.stage_id != stage_id);
        self.ended.retain(|ended| *ended != stage_id);
        self.ended.push_back(stage_id);
        if self.ended.len() > MAX_ENDED_STAGES {
            self.ended.pop_front();
        }
        cx.notify();
    }

    fn remove_expired(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let before = self.live.len();
        self.live
            .retain(|live| now.duration_since(live.seen_at) < ANNOUNCEMENT_TTL);
        // The cards' elapsed times move on too.
        if before > 0 {
            cx.notify();
        }
    }
}

impl LiveStage {
    pub fn new(
        stage_id: String,
        title: String,
        ticket: String,
        host_pubkey: String,
        started_at: u64,
    ) -> Self {
        Self {
            stage_id,
            title,
            ticket,
            host_pubkey,
            started_at,
            seen_at: Instant::now(),
        }
    }
}

/// How long ago a stage started, as a stage card shows it.
pub fn elapsed_label(started_at: u64, now: u64) -> String {
    let secs = now.saturating_sub(started_at) / 1000;
    if secs < 60 {
        return "just started".into();
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins}m");
    }
    format!("{}h {}m", mins / 60, mins % 60)
}

/// The cards of the stages followed users announced, above the feed, each with Join,
/// which opens the stage page with its ticket filled in.
pub fn live_cards(model: &StageModel, cx: &App) -> Option<AnyElement> {
    if model.live.is_empty() {
        return None;
    }
    Some(
        v_flex()
            .gap_2()
            .px_4()
            .pt_3()
            .children(cards(model, "live", cx))
            .into_any_element(),
    )
}

/// The right sidebar: the same cards under a "Live Stages" heading, beside every page of
/// a wide window.
pub fn live_panel(model: &StageModel, cx: &App) -> Option<AnyElement> {
    if model.live.is_empty() {
        return None;
    }
    let theme = cx.theme();
    Some(
        v_flex()
            .id("live-panel")
            .test_support()
            .w(rems(17.5))
            .h_full()
            .flex_none()
            .gap_3()
            .p_4()
            .border_l_1()
            .border_color(theme.border)
            .overflow_y_scroll()
            .child(
                div()
                    .pb_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child("LIVE STAGES"),
            )
            .children(cards(model, "panel", cx))
            .into_any_element(),
    )
}

/// The cards, with ids `{prefix}-{stage id}` and Join buttons `{prefix}-join-{stage id}`.
fn cards<'a>(
    model: &'a StageModel,
    prefix: &'static str,
    cx: &'a App,
) -> impl Iterator<Item = AnyElement> + 'a {
    let theme = cx.theme();
    let (border, danger, muted) = (theme.border, theme.danger, theme.muted_foreground);
    let cache = model.cache.read(cx);
    let now = now_millis();
    model.live.iter().map(move |live| {
        let ticket = live.ticket.clone();
        h_flex()
            .id(SharedString::from(format!("{prefix}-{}", live.stage_id)))
            .test_support()
            .gap_3()
            .px_3()
            .py_2()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(border)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(danger)
                    .child("LIVE"),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(live.title.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "{prefix}-host-{}",
                                live.stage_id
                            )))
                            .test_support()
                            .child(
                                Label::new(format!(
                                    "{} · {}",
                                    cache.display_name(&live.host_pubkey),
                                    elapsed_label(live.started_at, now)
                                ))
                                .text_xs()
                                .text_color(muted)
                                .truncate(),
                            ),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!(
                    "{prefix}-join-{}",
                    live.stage_id
                )))
                .label("Join")
                .small()
                .primary()
                .on_click(move |_, _, cx| open_stage(Some(ticket.clone()), cx)),
            )
            .into_any_element()
    })
}

/// The bar shown on other pages while the user is in a stage: its title and the user's
/// role (which open the stage page), Mute for a speaker, and Leave, or End for the host.
pub struct StageIndicator {
    model: Entity<StageModel>,
    busy: bool,
    error: Option<SharedString>,
    _observe: Subscription,
}

impl StageIndicator {
    pub fn new(model: Entity<StageModel>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            busy: false,
            error: None,
            _observe: observe,
        }
    }

    pub fn shown(&self, cx: &App) -> bool {
        self.model.read(cx).stage.is_some()
    }

    fn run(
        &mut self,
        failure: &'static str,
        action: impl FnOnce(&mut StageModel, &mut Context<StageModel>) -> Task<CmdResult<()>>,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let task = self.model.update(cx, action);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(e) = result {
                    this.error = Some(format!("{failure}: {e}").into());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for StageIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let Some(stage) = model.stage.as_ref() else {
            return div().into_any_element();
        };
        let host_muted = model.host_muted();
        let muted = stage.self_muted || host_muted;
        let theme = cx.theme();
        let (border, danger, muted_color, surface) = (
            theme.border,
            theme.danger,
            theme.muted_foreground,
            theme.secondary,
        );
        let leave = if stage.my_role == StageRole::Host {
            "End"
        } else {
            "Leave"
        };
        let speaker = can_speak(stage.my_role);
        let (title, role) = (stage.title.clone(), format!("{:?}", stage.my_role));
        h_flex()
            .id("stage-indicator")
            .test_support()
            .gap_2()
            .px_3()
            .py_1p5()
            .items_center()
            .border_b_1()
            .border_color(border)
            .bg(surface)
            .child(div().size_2().rounded_full().bg(danger))
            .child(
                h_flex()
                    .id("indicator-open")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .cursor_pointer()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_xs().text_color(muted_color).child(role))
                    .on_click(|_, _, cx| open_stage(None, cx)),
            )
            .when_some(self.error.clone(), |bar, error| {
                bar.child(
                    div()
                        .id("indicator-error")
                        .test_support()
                        .text_xs()
                        .text_color(danger)
                        .child(error),
                )
            })
            .when(speaker, |bar| {
                bar.child(
                    Button::new("indicator-mute")
                        .label(if host_muted {
                            "Muted by host"
                        } else if muted {
                            "Unmute"
                        } else {
                            "Mute"
                        })
                        .xsmall()
                        .outline()
                        .disabled(self.busy || host_muted)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run("Mute failed", |model, cx| model.toggle_mute(cx), cx)
                        })),
                )
            })
            .child(
                Button::new("indicator-leave")
                    .label(leave)
                    .xsmall()
                    .danger()
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run("Leave failed", move |model, cx| model.exit(false, cx), cx)
                    })),
            )
            .into_any_element()
    }
}

/// The stage page: creating or joining a stage, or the room of the stage the user is in.
pub struct StageView {
    model: Entity<StageModel>,
    cache: Entity<Cache>,
    title: Entity<InputState>,
    ticket: Entity<InputState>,
    chat: Entity<InputState>,
    /// The ticket of the stage the user created, to share.
    created_ticket: Option<String>,
    error: Option<SharedString>,
    busy: bool,
    /// The participant whose actions are shown.
    selected: Option<String>,
    confirming_ban: bool,
    toast: Option<SharedString>,
    _toast_reset: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl StageView {
    pub fn new(
        model: Entity<StageModel>,
        cache: Entity<Cache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Stage title"));
        let ticket = cx.new(|cx| InputState::new(window, cx).placeholder("Paste invite ticket"));
        let chat = cx.new(|cx| InputState::new(window, cx).placeholder("Chat..."));
        let subscriptions =
            vec![
                cx.observe(&model, |this, model, cx| {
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

    fn show_toast(&mut self, text: String, cx: &mut Context<Self>) {
        self.toast = Some(text.into());
        self._toast_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Run a command of the room; a failure is shown as `failure` and the error.
    fn run<T: 'static>(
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
                    log::warn!("{failure}: {e}");
                    this.show_toast(format!("{failure}: {e}"), cx);
                }
                done(this, result.is_ok(), cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn exit(&mut self, end: bool, cx: &mut Context<Self>) {
        let task = self.model.update(cx, |model, cx| model.exit(end, cx));
        let failure = if end {
            "Failed to end the stage"
        } else {
            "Failed to leave the stage"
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

    fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    this.show_toast(format!("Message not sent: {e}"), cx);
                    // The text is put back unless the user typed something meanwhile.
                    if chat.read(cx).value().is_empty() {
                        chat.update(cx, |input, cx| input.set_value(text, window, cx));
                    }
                }
            });
        })
        .detach();
    }

    fn send_reaction(&mut self, emoji: &'static str, cx: &mut Context<Self>) {
        let task = Node::global(cx)
            .call(move |state| async move { api::stage_send_reaction(&state, emoji.into()).await });
        let task = cx.background_spawn(task);
        self.run("Reaction not sent", task, |_, _, _| {}, cx);
    }

    /// Run a host or co-host command for `pubkey`, then close its actions.
    fn moderate(
        &mut self,
        failure: &'static str,
        command: fn(
            std::sync::Arc<proscenium_core::AppState>,
            String,
        ) -> futures_lite::future::Boxed<CmdResult<()>>,
        pubkey: String,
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

    fn select(&mut self, pubkey: &str, cx: &mut Context<Self>) {
        self.confirming_ban = false;
        self.selected = if self.selected.as_deref() == Some(pubkey) {
            None
        } else {
            Some(pubkey.to_string())
        };
        cx.notify();
    }

    fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_toast("Copied".into(), cx);
    }

    fn landing(&self, cx: &mut Context<Self>) -> AnyElement {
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
        let card = |heading: &'static str| {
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
                    .child("Stage"),
            )
            .child(
                div()
                    .text_color(muted)
                    .child("Live audio rooms for your community"),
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
                        card("Create a Stage")
                            .child(Input::new(&self.title).disabled(self.busy))
                            .child(
                                Button::new("create-stage")
                                    .label(if self.busy {
                                        "Creating..."
                                    } else {
                                        "Create Stage"
                                    })
                                    .primary()
                                    .disabled(self.busy || title_empty)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.create(window, cx)),
                                    ),
                            ),
                    )
                    .child(
                        card("Join a Stage")
                            .child(Input::new(&self.ticket).disabled(self.busy))
                            .child(
                                Button::new("join-stage")
                                    .label(if self.busy {
                                        "Joining..."
                                    } else {
                                        "Join Stage"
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
                                .child("Share this invite ticket:"),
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
                                        .label("Copy")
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

    fn speaker_card(
        &self,
        participant: &StageParticipant,
        me: &str,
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
            StageRole::Host => Some("H"),
            StageRole::CoHost => Some("C"),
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
                                .child("muted"),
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

    fn room(&self, stage: &StageState, window: &Window, cx: &mut Context<Self>) -> AnyElement {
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
        let names: HashMap<String, String> = stage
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
        let section = |label: String| {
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
                                    .label("Invite")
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
                        .child(format!(
                            "{count} participant{} · {:?}",
                            if count == 1 { "" } else { "s" },
                            stage.my_role
                        )),
                );

        let speaker_cards: Vec<_> = speakers
            .iter()
            .zip(speaker_pictures)
            .map(|(p, picture)| self.speaker_card(p, &me, names[&p.pubkey].clone(), picture, cx))
            .collect();
        let mut main = v_flex()
            .flex_1()
            .min_w_0()
            .gap_4()
            .child(section(format!("On Stage ({})", speakers.len())))
            .child(h_flex().gap_2().flex_wrap().children(speaker_cards));
        if !hands.is_empty() {
            main =
                main.child(section(format!("Raised Hands ({})", hands.len())))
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
                                            .label("Promote")
                                            .xsmall()
                                            .primary()
                                            .flex_shrink_0()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.moderate(
                                                    "Promote failed",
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
                .child(section(format!("Listeners ({})", listeners.len())))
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
                                            .child("hand"),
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
                    .child("No messages yet")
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
                    .children(messages),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.chat)))
                    .child(
                        Button::new("chat-send")
                            .label("Send")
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
                    .label("Muted by host")
                    .outline()
                    .disabled(true)
            } else {
                Button::new("stage-mute")
                    .label(if stage.self_muted { "Unmute" } else { "Mute" })
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let task = this.model.update(cx, |model, cx| model.toggle_mute(cx));
                        this.run("Failed to change mute state", task, |_, _, _| {}, cx);
                    }))
            }
        } else {
            Button::new("stage-hand")
                .label(if stage.hand_raised {
                    "Lower Hand"
                } else {
                    "Raise Hand"
                })
                .outline()
                .on_click(cx.listener(|this, _, _, cx| {
                    let task = this.model.update(cx, |model, cx| model.toggle_hand(cx));
                    this.run("Failed to change hand state", task, |_, _, _| {}, cx);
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
                .label("End Stage")
                .danger()
                .on_click(cx.listener(|this, _, _, cx| this.exit(true, cx)))
        } else {
            Button::new("stage-leave")
                .label("Leave")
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
    fn actions(
        &self,
        target: &StageParticipant,
        name: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (background, border) = (theme.background, theme.border);
        let pubkey = target.pubkey.clone();
        let action = |id: &'static str,
                      label: &'static str,
                      failure: &'static str,
                      command: fn(
            std::sync::Arc<proscenium_core::AppState>,
            String,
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
                    "Promote to Speaker",
                    "Promote failed",
                    |state, pubkey| {
                        Box::pin(async move { api::stage_promote_speaker(&state, pubkey).await })
                    },
                    cx,
                ));
            }
            StageRole::Speaker => {
                list = list.child(action(
                    "action-demote",
                    "Demote to Listener",
                    "Demote failed",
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
                    .label("Muted by host")
                    .small()
                    .ghost()
                    .w_full()
                    .disabled(true)
            } else {
                action(
                    "action-mute",
                    "Mute microphone",
                    "Mute failed",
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
                    "Remove from stage",
                    "Kick failed",
                    |state, pubkey| Box::pin(async move { api::stage_kick(&state, pubkey).await }),
                    cx,
                )
                .danger(),
            );
            list = list.child(if self.confirming_ban {
                action(
                    "action-ban-confirm",
                    "Confirm ban: cannot rejoin this stage",
                    "Ban failed",
                    |state, pubkey| Box::pin(async move { api::stage_ban(&state, pubkey).await }),
                    cx,
                )
                .danger()
            } else {
                Button::new("action-ban")
                    .label("Ban from stage")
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
                            .label("Close")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppView;
    use crate::app::tests::{click, open, open_sized, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, Bounds, ElementId, Pixels, TestAppContext, px, size};
    use proscenium_core::host::AppEvent;
    use proscenium_types::short_id;

    fn pubkey() -> String {
        iroh::SecretKey::generate().public().to_string()
    }

    /// The text painted inside the element `id` in the next frame, in paint order,
    /// joined by spaces.
    fn text_in(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> String {
        let id = ElementId::Name(SharedString::from(id.to_string()));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            gpui_kit::base::test_support::texts(window)
                .iter()
                .filter(|text| text.path().contains(&id))
                .map(|text| text.text().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .expect("app window")
    }

    fn bounds(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> Bounds<Pixels> {
        let id = SharedString::from(id.to_string());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find(id).bounds()
        })
        .expect("app window")
    }

    /// Give `pubkey` a stored profile named `display_name` in the app's cache, which
    /// names stage participants.
    fn name(app: &Entity<AppView>, pubkey: &str, display_name: &str, cx: &mut TestAppContext) {
        let cache = app.read_with(cx, |app, _| app.cache().clone());
        let profile = proscenium_types::Profile {
            display_name: display_name.into(),
            bio: String::new(),
            avatar_hash: None,
            avatar_ticket: None,
            visibility: proscenium_types::Visibility::Public,
            updated_at: 0,
            signature: String::new(),
        };
        cache.update(cx, |cache, cx| {
            cache.insert_profile(pubkey.into(), profile, cx)
        });
    }

    fn member(pubkey: &str, role: StageRole) -> StageParticipant {
        StageParticipant {
            pubkey: pubkey.into(),
            role,
            hand_raised: false,
            self_muted: false,
            host_muted: false,
        }
    }

    fn snapshot(
        stage_id: &str,
        me: &str,
        my_role: StageRole,
        participants: Vec<StageParticipant>,
    ) -> AppEvent {
        AppEvent::Stage(StageEvent::StateSnapshot(StageState {
            stage_id: stage_id.into(),
            title: format!("Stage {stage_id}"),
            host_pubkey: participants[0].pubkey.clone(),
            my_pubkey: me.into(),
            my_role,
            participants,
            started_at: now_millis(),
            ticket: (my_role == StageRole::Host).then(|| format!("ticket-{stage_id}")),
            self_muted: false,
            hand_raised: false,
        }))
    }

    /// Stages are not created, joined or spoken in here: that opens audio devices. The
    /// node's stage events are delivered as it would emit them; leaving, ending and
    /// moderating are clicked, and the node, in no stage, refuses them.
    #[gpui_kit::test]
    fn a_stage_is_shown_from_its_events(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        wait_until(cx, |cx| shows(window, "nav-stage", cx));
        cx.run_until_parked();
        let model = app.read_with(cx, |app, _| app.stage().clone());
        let me = node.pubkey();
        let (speaker, raiser, listener, newcomer) = (pubkey(), pubkey(), pubkey(), pubkey());

        click(window, "nav-stage", cx);
        wait_until(cx, |cx| shows(window, "stage-landing", cx));
        assert!(!shows(window, "stage-indicator", cx));

        name(&app, &speaker, "Sam", cx);
        let mut muted_speaker = member(&speaker, StageRole::Speaker);
        muted_speaker.self_muted = true;
        let mut hand = member(&raiser, StageRole::Listener);
        hand.hand_raised = true;
        node.emit(snapshot(
            "one",
            &me,
            StageRole::Host,
            vec![
                member(&me, StageRole::Host),
                muted_speaker,
                hand,
                member(&listener, StageRole::Listener),
            ],
        ));
        wait_until(cx, |cx| shows(window, "stage-title", cx));
        for id in [
            format!("speaker-{me}"),
            format!("speaker-{speaker}"),
            format!("muted-{speaker}"),
            format!("listener-{raiser}"),
            format!("hand-{raiser}"),
            format!("promote-hand-{raiser}"),
            format!("listener-{listener}"),
            "stage-invite".into(),
            "stage-mute".into(),
            "stage-end".into(),
            "chat-empty".into(),
        ] {
            assert!(shows(window, &id, cx), "{id}");
        }
        assert!(!shows(window, "stage-leave", cx));
        assert!(!shows(window, "stage-hand", cx));
        assert!(!shows(window, &format!("speaker-{raiser}"), cx));

        // Chat names a participant by their stage name and a sender without a profile by
        // short id.
        node.emit(AppEvent::Stage(StageEvent::Chat {
            pubkey: speaker.clone(),
            text: "hello".into(),
        }));
        node.emit(AppEvent::Stage(StageEvent::Chat {
            pubkey: newcomer.clone(),
            text: "x".repeat(MAX_CHAT_CHARS + 10),
        }));
        wait_until(cx, |cx| {
            model.read_with(cx, |model, _| model.chat.len() == 2)
        });
        let (first, second) = model.read_with(cx, |model, _| {
            assert_eq!(model.chat[0].text, "hello");
            assert_eq!(model.chat[1].text.chars().count(), MAX_CHAT_CHARS);
            (model.chat[0].id, model.chat[1].id)
        });
        assert_eq!(text_in(window, &format!("chat-{first}"), cx), "Sam");
        assert_eq!(
            text_in(window, &format!("chat-{second}"), cx),
            short_id(&newcomer)
        );
        assert!(!shows(window, "chat-empty", cx));

        // Reactions float for a moment.
        node.emit(AppEvent::Stage(StageEvent::Reaction {
            pubkey: speaker.clone(),
            emoji: QUICK_REACTIONS[0].into(),
        }));
        wait_until(cx, |cx| {
            model.read_with(cx, |model, _| !model.reactions.is_empty())
        });
        let reaction = model.read_with(cx, |model, _| model.reactions[0].id);
        assert!(shows(window, &format!("floating-{reaction}"), cx));
        cx.executor().advance_clock(REACTION_LIFETIME);
        assert!(!shows(window, &format!("floating-{reaction}"), cx));

        // Joins, departures, roles, mutes and hands.
        for event in [
            StageEvent::ParticipantJoined {
                pubkey: newcomer.clone(),
                role: StageRole::Listener,
            },
            StageEvent::ParticipantLeft {
                pubkey: raiser.clone(),
            },
            StageEvent::RoleChanged {
                pubkey: listener.clone(),
                role: StageRole::Speaker,
            },
            StageEvent::MuteChanged {
                pubkey: speaker.clone(),
                self_muted: false,
                host_muted: false,
            },
            StageEvent::HandRaised {
                pubkey: newcomer.clone(),
            },
        ] {
            node.emit(AppEvent::Stage(event));
        }
        wait_until(cx, |cx| shows(window, &format!("hand-{newcomer}"), cx));
        assert!(shows(window, &format!("listener-{newcomer}"), cx));
        assert!(!shows(window, &format!("listener-{raiser}"), cx));
        assert!(shows(window, &format!("speaker-{listener}"), cx));
        assert!(!shows(window, &format!("listener-{listener}"), cx));
        assert!(!shows(window, &format!("muted-{speaker}"), cx));
        node.emit(AppEvent::Stage(StageEvent::HandLowered {
            pubkey: newcomer.clone(),
        }));
        wait_until(cx, |cx| !shows(window, &format!("hand-{newcomer}"), cx));
        model.read_with(cx, |model, _| {
            let stage = model.stage().expect("in a stage");
            assert_eq!(stage.participants.len(), 4);
        });

        // A host mute shows on the speaker; the user's own mute shows on the controls.
        node.emit(AppEvent::Stage(StageEvent::MuteChanged {
            pubkey: speaker.clone(),
            self_muted: false,
            host_muted: true,
        }));
        node.emit(AppEvent::Stage(StageEvent::MuteChanged {
            pubkey: me.clone(),
            self_muted: true,
            host_muted: false,
        }));
        wait_until(cx, |cx| shows(window, &format!("muted-{me}"), cx));
        assert!(shows(window, &format!("muted-{speaker}"), cx));
        assert!(model.read_with(cx, |model, _| model.stage().is_some_and(|s| s.self_muted)));

        // The host's actions for a speaker; a refused one is shown and closes them.
        click(window, &format!("speaker-{speaker}"), cx);
        wait_until(cx, |cx| shows(window, "participant-actions", cx));
        assert!(shows(window, "action-demote", cx));
        assert!(!shows(window, "action-promote", cx));
        let mute_disabled = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("action-mute").disabled() == Some(true)
            })
            .expect("app window");
        assert!(
            mute_disabled,
            "a speaker muted by the host cannot be muted again"
        );
        click(window, "action-ban", cx);
        wait_until(cx, |cx| shows(window, "action-ban-confirm", cx));
        click(window, "action-close", cx);
        wait_until(cx, |cx| !shows(window, "participant-actions", cx));
        click(window, &format!("listener-{newcomer}"), cx);
        wait_until(cx, |cx| shows(window, "action-promote", cx));
        assert!(!shows(window, "action-ban-confirm", cx));
        click(window, "action-kick", cx);
        wait_until(cx, |cx| shows(window, "stage-toast", cx));
        assert!(!shows(window, "participant-actions", cx));
        // The user's own card has no actions.
        click(window, &format!("speaker-{me}"), cx);
        cx.run_until_parked();
        assert!(!shows(window, "participant-actions", cx));
        cx.executor().advance_clock(TOAST_DURATION);
        assert!(!shows(window, "stage-toast", cx));

        node.emit(AppEvent::Stage(StageEvent::MicrophoneUnavailable {
            reason: "no device".into(),
        }));
        wait_until(cx, |cx| shows(window, "stage-warning", cx));

        // Other pages show the indicator, which opens the stage again.
        click(window, "nav-feed", cx);
        wait_until(cx, |cx| shows(window, "stage-indicator", cx));
        assert!(shows(window, "indicator-mute", cx));
        click(window, "indicator-open", cx);
        wait_until(cx, |cx| shows(window, "stage-title", cx));
        assert!(!shows(window, "stage-indicator", cx));

        // The node is in no stage, so ending fails there and the stage is left.
        click(window, "stage-end", cx);
        wait_until(cx, |cx| shows(window, "stage-landing", cx));
        assert!(!shows(window, "stage-error", cx));
        assert!(!shows(window, "stage-toast", cx));

        // A listener's stage: raising a hand, leaving, no host actions.
        let host = pubkey();
        node.emit(snapshot(
            "two",
            &me,
            StageRole::Listener,
            vec![
                member(&host, StageRole::Host),
                member(&me, StageRole::Listener),
            ],
        ));
        wait_until(cx, |cx| shows(window, "stage-hand", cx));
        assert!(shows(window, "stage-leave", cx));
        assert!(!shows(window, "stage-end", cx));
        assert!(!shows(window, "stage-invite", cx));
        assert!(!shows(window, "stage-mute", cx));
        assert!(shows(window, "chat-empty", cx));
        click(window, &format!("speaker-{host}"), cx);
        cx.run_until_parked();
        assert!(!shows(window, "participant-actions", cx));

        // The chat stays with its stage.
        let chat = |cx: &mut TestAppContext| model.read_with(cx, |model, _| model.chat.len());
        node.emit(AppEvent::Stage(StageEvent::Chat {
            pubkey: host.clone(),
            text: "welcome".into(),
        }));
        let listeners = vec![
            member(&host, StageRole::Host),
            member(&me, StageRole::Listener),
        ];
        node.emit(snapshot("two", &me, StageRole::Listener, listeners.clone()));
        wait_until(cx, |cx| chat(cx) == 1);
        node.emit(snapshot("four", &me, StageRole::Listener, listeners));
        wait_until(cx, |cx| chat(cx) == 0);

        click(window, "nav-feed", cx);
        wait_until(cx, |cx| shows(window, "stage-indicator", cx));
        assert!(!shows(window, "indicator-mute", cx));

        // The end of another stage is not this one's.
        node.emit(AppEvent::Stage(StageEvent::Ended {
            stage_id: "two".into(),
        }));
        cx.run_until_parked();
        assert!(shows(window, "stage-indicator", cx));
        node.emit(AppEvent::Stage(StageEvent::Ended {
            stage_id: "four".into(),
        }));
        wait_until(cx, |cx| !shows(window, "stage-indicator", cx));
        click(window, "nav-stage", cx);
        wait_until(cx, |cx| shows(window, "stage-error", cx));
        assert_eq!(
            model.read_with(cx, |model, _| model.notice.clone()),
            Some("The stage ended.".into())
        );

        node.emit(snapshot(
            "three",
            &me,
            StageRole::Speaker,
            vec![
                member(&host, StageRole::Host),
                member(&me, StageRole::Speaker),
            ],
        ));
        wait_until(cx, |cx| shows(window, "stage-mute", cx));
        assert!(model.read_with(cx, |model, _| model.notice.is_none()));
        node.emit(AppEvent::Stage(StageEvent::MuteChanged {
            pubkey: me.clone(),
            self_muted: false,
            host_muted: true,
        }));
        wait_until(cx, |cx| shows(window, "stage-muted-by-host", cx));
        node.emit(AppEvent::Stage(StageEvent::Kicked));
        wait_until(cx, |cx| shows(window, "stage-landing", cx));
        assert_eq!(
            model.read_with(cx, |model, _| model.notice.clone()),
            Some("You were removed from the stage.".into())
        );
    }

    /// Participants, chat senders and announcing hosts are named from their stored
    /// profiles; without one, by short id.
    #[gpui_kit::test]
    fn participants_are_named_from_their_stored_profiles(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let (me, bea, stranger) = (node.pubkey(), peer.pubkey(), pubkey());
        let stored = {
            let bea = bea.clone();
            node.run(move |state| async move { api::get_remote_profile(&state, bea).await })
        };
        assert_eq!(stored.map(|p| p.display_name).as_deref(), Some("Bea"));
        let (window, app) = open(cx, node.take_events());
        wait_until(cx, |cx| shows(window, "nav-stage", cx));
        cx.run_until_parked();
        let model = app.read_with(cx, |app, _| app.stage().clone());

        click(window, "nav-stage", cx);
        let mut hand = member(&bea, StageRole::Listener);
        hand.hand_raised = true;
        node.emit(snapshot(
            "one",
            &me,
            StageRole::Host,
            vec![
                member(&me, StageRole::Host),
                hand,
                member(&stranger, StageRole::Listener),
            ],
        ));
        wait_until(cx, |cx| {
            text_in(window, &format!("raised-{bea}"), cx).ends_with("Bea")
        });
        assert!(text_in(window, &format!("speaker-{me}"), cx).ends_with("Tess"));
        assert_eq!(text_in(window, &format!("listener-{bea}"), cx), "Bea");
        assert_eq!(
            text_in(window, &format!("listener-{stranger}"), cx),
            short_id(&stranger)
        );

        node.emit(AppEvent::Stage(StageEvent::Chat {
            pubkey: bea.clone(),
            text: "hi".into(),
        }));
        wait_until(cx, |cx| {
            model.read_with(cx, |model, _| model.chat.len() == 1)
        });
        let id = model.read_with(cx, |model, _| model.chat[0].id);
        assert_eq!(text_in(window, &format!("chat-{id}"), cx), "Bea");

        node.emit(AppEvent::StageAnnounced {
            stage_id: "a".into(),
            title: "Stage a".into(),
            ticket: "ticket-a".into(),
            host_pubkey: bea.clone(),
            started_at: now_millis(),
        });
        click(window, "nav-feed", cx);
        wait_until(cx, |cx| shows(window, "live-host-a", cx));
        assert!(text_in(window, "live-host-a", cx).starts_with("Bea"));
    }

    /// In a phone-width window the chat is under the participants, and no control or
    /// name reaches past the window's right edge.
    #[gpui_kit::test]
    fn a_narrow_room_fits_its_window(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let width = px(400.);
        let (window, app) = open_sized(cx, node.take_events(), size(width, px(800.)));
        wait_until(cx, |cx| shows(window, "nav-stage", cx));
        cx.run_until_parked();
        click(window, "nav-stage", cx);
        let (me, raiser) = (node.pubkey(), pubkey());
        let mut hand = member(&raiser, StageRole::Listener);
        hand.hand_raised = true;
        name(
            &app,
            &raiser,
            "A listener whose name is longer than the column",
            cx,
        );
        node.emit(snapshot(
            "one",
            &me,
            StageRole::Host,
            vec![member(&me, StageRole::Host), hand],
        ));
        wait_until(cx, |cx| {
            shows(window, &format!("promote-hand-{raiser}"), cx)
        });
        for id in [
            format!("promote-hand-{raiser}"),
            format!("raised-{raiser}"),
            format!("listener-{raiser}"),
            format!("hand-{raiser}"),
            "stage-chat-panel".into(),
            "chat-send".into(),
            "stage-mute".into(),
            format!("reaction-{}", QUICK_REACTIONS.len() - 1),
            "stage-end".into(),
        ] {
            let right = bounds(window, &id, cx).right();
            assert!(right <= width, "{id} ends at {right:?}");
        }
        let (room, chat) = (
            bounds(window, "stage-room", cx),
            bounds(window, "stage-chat-panel", cx),
        );
        assert!(chat.top() >= room.bottom(), "{room:?} {chat:?}");
        // The long name is cut at the column's edge, not shrunk to nothing.
        let chip = bounds(window, &format!("listener-{raiser}"), cx);
        assert!(chip.size.width > width / 2., "{chip:?}");
        // The reactions have a row of their own above Mute and End Stage.
        let (reaction, end) = (
            bounds(window, "reaction-0", cx),
            bounds(window, "stage-end", cx),
        );
        assert!(reaction.bottom() <= end.top(), "{reaction:?} {end:?}");
    }

    #[gpui_kit::test]
    fn announced_stages_are_shown_until_they_end_or_expire(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        wait_until(cx, |cx| shows(window, "nav-feed", cx));
        cx.run_until_parked();
        let announce = |id: &str| {
            node.emit(AppEvent::StageAnnounced {
                stage_id: id.into(),
                title: format!("Stage {id}"),
                ticket: format!("ticket-{id}"),
                host_pubkey: pubkey(),
                started_at: now_millis() - 5 * 60 * 1000,
            })
        };

        announce("a");
        announce("b");
        wait_until(cx, |cx| shows(window, "live-b", cx));
        assert!(shows(window, "live-a", cx));
        // The window is too narrow for the panel beside the page.
        assert!(!shows(window, "live-panel", cx));
        click(window, "live-join-a", cx);
        wait_until(cx, |cx| shows(window, "stage-landing", cx));
        let ticket = app.read_with(cx, |app, cx| {
            app.stage_view()
                .read(cx)
                .ticket_input()
                .read(cx)
                .value()
                .to_string()
        });
        assert_eq!(ticket, "ticket-a");

        click(window, "nav-feed", cx);
        wait_until(cx, |cx| shows(window, "live-a", cx));
        node.emit(AppEvent::StageEndedRemote("a".into()));
        wait_until(cx, |cx| !shows(window, "live-a", cx));
        // An announcement sent before the end does not bring the stage back.
        announce("a");
        announce("b");
        cx.run_until_parked();
        assert!(!shows(window, "live-a", cx));

        // Announcements expire unless repeated.
        cx.executor()
            .advance_clock(ANNOUNCEMENT_TTL - ANNOUNCEMENT_SWEEP);
        announce("c");
        cx.run_until_parked();
        cx.executor().advance_clock(ANNOUNCEMENT_SWEEP * 2);
        assert!(!shows(window, "live-b", cx));
        assert!(shows(window, "live-c", cx));
        let live: Vec<String> = app.read_with(cx, |app, cx| {
            app.stage()
                .read(cx)
                .live()
                .iter()
                .map(|live| live.stage_id.clone())
                .collect()
        });
        assert_eq!(live, ["c"]);
    }

    #[gpui_kit::test]
    fn a_wide_window_shows_live_stages_beside_every_page(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, _) = open_sized(cx, node.take_events(), size(px(1200.), px(800.)));
        wait_until(cx, |cx| shows(window, "nav-discover", cx));
        cx.run_until_parked();
        assert!(!shows(window, "live-panel", cx));
        node.emit(AppEvent::StageAnnounced {
            stage_id: "a".into(),
            title: "Stage a".into(),
            ticket: "ticket-a".into(),
            host_pubkey: pubkey(),
            started_at: now_millis(),
        });
        wait_until(cx, |cx| shows(window, "panel-a", cx));
        assert!(shows(window, "live-a", cx), "the feed shows it too");
        click(window, "nav-discover", cx);
        cx.run_until_parked();
        assert!(shows(window, "panel-a", cx));
        assert!(!shows(window, "live-a", cx));
        click(window, "panel-join-a", cx);
        wait_until(cx, |cx| shows(window, "stage-landing", cx));
        assert!(shows(window, "live-panel", cx));
    }

    #[test]
    fn elapsed_times_are_read() {
        let start = 1_000_000;
        assert_eq!(elapsed_label(start, start + 59_999), "just started");
        assert_eq!(elapsed_label(start, start + 60_000), "1m");
        assert_eq!(elapsed_label(start, start + 59 * 60_000), "59m");
        assert_eq!(elapsed_label(start, start + 125 * 60_000), "2h 5m");
        assert_eq!(elapsed_label(start + 10, start), "just started");
    }
}
