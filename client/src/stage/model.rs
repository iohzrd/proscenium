//! The state of the stage the user is in, and the stages followed users announce.

use crate::background;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::microphone;
use crate::translate::tr;
use gpui_kit::{Context, Entity, SharedString, Subscription, Task};
use node::api;
use node::error::CmdResult;
use node::types::{StageEvent, StageParticipant, StageState};
use protocol::{Id, Pubkey, StageRole, truncate_chars};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(super) const MAX_CHAT_MESSAGES: usize = 200;
pub(super) const MAX_CHAT_CHARS: usize = 500;
pub(super) const MAX_REACTIONS: usize = 30;
pub(super) const MAX_REACTION_CHARS: usize = 16;
pub(super) const REACTION_LIFETIME: Duration = Duration::from_secs(2);
/// A Public host repeats its announcement every 30 s on gossip and any other host pushes
/// it every 90 s; an announcement not repeated within this time is removed.
pub(super) const ANNOUNCEMENT_TTL: Duration = Duration::from_secs(120);
pub(super) const ANNOUNCEMENT_SWEEP: Duration = Duration::from_secs(15);
pub(super) const MAX_LIVE_STAGES: usize = 50;
/// Ended stages remembered, so that an announcement arriving after the end does not show
/// the stage again.
pub(super) const MAX_ENDED_STAGES: usize = 200;

pub struct ChatMessage {
    pub(super) id: u64,
    /// The sender, named when the message is drawn, so a profile loaded later applies.
    pub(super) pubkey: Pubkey,
    pub(super) text: String,
}

pub struct Reaction {
    pub(super) id: u64,
    pub(super) emoji: String,
    /// Horizontal position, as a fraction of the room's width.
    pub(super) x: f32,
}

/// A stage a followed user announced.
#[derive(Clone)]
pub struct LiveStage {
    pub stage_id: Id,
    pub title: String,
    pub ticket: String,
    pub host_pubkey: Pubkey,
    /// Unix ms.
    pub started_at: u64,
    pub(super) seen_at: Instant,
}

pub(super) fn participant_mut<'a>(
    stage: &'a mut StageState,
    pubkey: &Pubkey,
) -> Option<&'a mut StageParticipant> {
    stage.participants.iter_mut().find(|p| p.pubkey == pubkey)
}

pub(super) fn set_hand(stage: &mut StageState, pubkey: &Pubkey, raised: bool) {
    if let Some(participant) = participant_mut(stage, pubkey) {
        participant.hand_raised = raised;
    }
    if pubkey == stage.my_pubkey {
        stage.hand_raised = raised;
    }
}

pub(super) fn can_speak(role: StageRole) -> bool {
    matches!(
        role,
        StageRole::Host | StageRole::CoHost | StageRole::Speaker
    )
}

/// The name of `role`, as the stage shows it.
pub(super) fn role_label(role: StageRole) -> SharedString {
    match role {
        StageRole::Host => tr!("Host"),
        StageRole::CoHost => tr!("CoHost"),
        StageRole::Speaker => tr!("Speaker"),
        StageRole::Listener => tr!("Listener"),
    }
}

/// The stage the user is in, its chat and reactions, and the stages followed users
/// announce. The app keeps it current from the node's events on every page.
pub struct StageModel {
    /// Loads the profiles of participants, chat senders and announcing hosts.
    pub(super) cache: Entity<Cache>,
    pub(super) stage: Option<StageState>,
    pub(super) chat: Vec<ChatMessage>,
    pub(super) reactions: Vec<Reaction>,
    /// Why the last stage was left without the user asking; cleared by the next stage.
    pub(super) notice: Option<SharedString>,
    /// A problem of the current stage; cleared when it is left.
    pub(super) warning: Option<SharedString>,
    pub(super) next_id: u64,
    /// A leave or end the user asked for is under way.
    pub(super) leaving: bool,
    /// In the order they were first announced.
    pub(super) live: Vec<LiveStage>,
    pub(super) ended: VecDeque<Id>,
    pub(super) _sweep: Task<()>,
    pub(super) _reaction_timers: Vec<Task<()>>,
    /// Keeps the microphone recording off screen while the user speaks.
    _microphone: Subscription,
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
        let microphone = cx.observe_self(|this, cx| background::set_stage(this.may_speak(), cx));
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
            _microphone: microphone,
        }
    }

    /// The user speaks on the stage, or raised their hand to. A hand is raised on
    /// screen, so the microphone is asked for then: the user may be promoted, and start
    /// speaking, while the app is off screen.
    fn may_speak(&self) -> bool {
        self.stage
            .as_ref()
            .is_some_and(|stage| can_speak(stage.my_role) || stage.hand_raised)
    }

    #[cfg(test)]
    pub fn stage(&self) -> Option<&StageState> {
        self.stage.as_ref()
    }

    #[cfg(test)]
    pub fn live(&self) -> &[LiveStage] {
        &self.live
    }

    pub(super) fn me(&self) -> Option<&StageParticipant> {
        let stage = self.stage.as_ref()?;
        stage
            .participants
            .iter()
            .find(|participant| participant.pubkey == stage.my_pubkey)
    }

    /// A host or co-host muted the user.
    pub(super) fn host_muted(&self) -> bool {
        self.me().is_some_and(|me| me.host_muted)
    }

    pub(super) fn clear(&mut self) {
        self.stage = None;
        self.chat.clear();
        self.reactions.clear();
        self._reaction_timers.clear();
        self.warning = None;
    }

    /// Load the stored profiles of `pubkeys` not loaded before.
    pub(super) fn load_profiles(
        &self,
        pubkeys: impl IntoIterator<Item = Pubkey>,
        cx: &mut Context<Self>,
    ) {
        self.cache
            .update(cx, |cache, cx| cache.load_profiles(pubkeys, cx));
    }

    /// Load the stored profiles of the participants of the current stage.
    pub(super) fn load_participants(&self, cx: &mut Context<Self>) {
        if let Some(stage) = &self.stage {
            let pubkeys: Vec<Pubkey> = stage
                .participants
                .iter()
                .map(|p| p.pubkey.clone())
                .collect();
            self.load_profiles(pubkeys, cx);
        }
    }

    pub(super) fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub(super) fn add_reaction(&mut self, emoji: &str, cx: &mut Context<Self>) {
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
                        self.notice = Some(tr!("The stage ended."));
                    }
                    self.clear();
                }
            }
            StageEvent::Kicked => {
                self.notice = Some(tr!("You were removed from the stage."));
                self.clear();
            }
            StageEvent::AuthFailed { source, reason } => {
                log::warn!("stage audio authentication failed from {source}: {reason}");
            }
            StageEvent::MicrophoneUnavailable { reason } => {
                self.warning = Some(tr!(
                    "Your microphone could not be opened, so the stage does not hear you: \
                     {reason}",
                    reason = reason
                ));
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
    pub(super) fn command<T, F, Fut>(&mut self, op: F, cx: &mut Context<Self>) -> Task<CmdResult<T>>
    where
        T: Send + 'static,
        F: FnOnce(std::sync::Arc<node::AppState>) -> Fut + 'static,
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

    pub fn record_end(&mut self, stage_id: Id, cx: &mut Context<Self>) {
        self.live.retain(|live| live.stage_id != stage_id);
        self.ended.retain(|ended| *ended != stage_id);
        self.ended.push_back(stage_id);
        if self.ended.len() > MAX_ENDED_STAGES {
            self.ended.pop_front();
        }
        cx.notify();
    }

    pub(super) fn remove_expired(&mut self, cx: &mut Context<Self>) {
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
        stage_id: Id,
        title: String,
        ticket: String,
        host_pubkey: Pubkey,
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
pub fn elapsed_label(started_at: u64, now: u64) -> SharedString {
    let secs = now.saturating_sub(started_at) / 1000;
    if secs < 60 {
        return tr!("just started");
    }
    let mins = secs / 60;
    if mins < 60 {
        return tr!("{minutes}m", minutes = mins);
    }
    tr!(
        "{hours}h {minutes}m",
        hours = mins / 60,
        minutes = mins % 60
    )
}
