use crate::align::AlignLabel;
use crate::attachments::{Attachments, Late, take_paste};
use crate::bridge::Node;
use crate::cache::Cache;
use crate::clock::{date_time_tooltip, time_ago};
use crate::post::{attachment_view, author, avatar, body};
use crate::scale::ScaledAvatar;
use crate::translate::tr;
use crate::util::{auto_loaded_pictures, clock_time, day_label, local_date};
use gpui_kit::component::bubble::{Bubble, BubbleVariant};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::message::MessageAlignment;
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, ExternalPaths, FontWeight, InteractiveElement,
    IntoElement, ParentElement, PromptLevel, Rems, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, TestSupportExt, TextInputAction,
    UniformListScrollHandle, Window, div, prelude::*, rems, uniform_list,
};
use jiff::tz::TimeZone;
use node::api;
use node::types::ConversationMeta;
use protocol::validation::MAX_MEDIA_COUNT;
use protocol::{Id, MediaAttachment, Pubkey, StoredMessage, now_millis, short_id};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::{Duration, Instant};

const PAGE_SIZE: usize = 50;

/// Bound on remembered delivery notices whose message is not in the list yet.
const MAX_DELIVERED_EARLY: usize = 200;
/// Most bytes of message text the node sends.
const MAX_MESSAGE_BYTES: usize = 10_000;

/// An own message without a delivery acknowledgement this long after it was sent is shown
/// as failed, with a retry.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// The shortest time between two typing signals to the peer.
const TYPING_SIGNAL_INTERVAL: Duration = Duration::from_secs(3);

/// How long the peer is shown typing after their last typing signal.
const TYPING_DISPLAY: Duration = Duration::from_secs(4);

/// Below this window width Messages shows the conversation list or a thread, not both.
const TWO_PANES_MIN_WIDTH: Rems = rems(56.25);

/// Direct messages: the conversation list beside the open conversation, or one of the two
/// in a narrow window.
pub struct MessagesView {
    cache: Entity<Cache>,
    conversations: Vec<ConversationMeta>,
    conversations_scroll: UniformListScrollHandle,
    /// The pubkey of the peer whose conversation is open.
    active: Option<Pubkey>,
    /// The open conversation, oldest first.
    messages: Vec<StoredMessage>,
    scroller: Entity<MessageScrollerState>,
    input: Entity<TextareaState>,
    attachments: Entity<Attachments>,
    peer_input: Entity<InputState>,
    /// Unsent text and attachments of the conversations not open, kept for when they
    /// open again, so that what was written to one peer is not sent to another.
    drafts: HashMap<Pubkey, (String, Vec<MediaAttachment>)>,
    /// The conversation whose draft each `take` of the attachments went to, and how many
    /// of its files are still being added (`Late`).
    uploads: HashMap<u64, (Pubkey, usize)>,
    /// Text the input is to show, set when the window is not at hand (`open`) and put
    /// in at the next render.
    input_text: Option<String>,
    loading_older: bool,
    older_exhausted: bool,
    error: Option<SharedString>,
    /// Ids of delivery notices that arrived before `send_dm` returned their message.
    delivered_early: HashSet<Id>,
    /// Whether the app shows the Messages page.
    shown: bool,
    window_active: bool,
    /// Whether the open conversation was marked read since it was opened.
    marked_read: bool,
    /// Own messages waiting for an acknowledgement, each with the timer that marks it
    /// failed.
    unacknowledged: HashMap<Id, Task<()>>,
    /// Own messages without an acknowledgement after `SEND_TIMEOUT`.
    failed: HashSet<Id>,
    last_typing_sent: Option<Instant>,
    /// Set while the peer is shown typing; ends the display when it completes.
    peer_typing: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl MessagesView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .input_action(TextInputAction::Send)
                .placeholder(tr!("Message"))
        });
        let peer_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Open a chat: pubkey")));
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let attachments = cx.new(|cx| Attachments::new(cache.clone(), cx));
        let subscriptions = vec![
            // Attachments of drafts are not sent: their blobs go with the view.
            cx.on_release(|this: &mut Self, cx| {
                for (_, (_, media)) in this.drafts.drain() {
                    crate::attachments::discard_media(media, cx);
                }
            }),
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.observe(&attachments, |_, _, cx| cx.notify()),
            cx.subscribe(&attachments, |this, _, late: &Late, cx| {
                this.late_attachment(late, cx)
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                this.report_read(cx);
            }),
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                    InputEvent::Change => {
                        this.send_typing(cx);
                        // The text may have gone over or back under the limit.
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &peer_input,
                window,
                |this, input, event: &InputEvent, window, cx| {
                    if let InputEvent::Change = event
                        && this.active.is_none()
                        && this.error.take().is_some()
                    {
                        cx.notify();
                    }
                    if let InputEvent::PressEnter { .. } = event {
                        let pubkey = input
                            .read(cx)
                            .value()
                            .trim()
                            .to_lowercase()
                            .parse::<Pubkey>()
                            .ok();
                        if let Some(pubkey) = pubkey.filter(|p| p != Node::global(cx).pubkey()) {
                            input.update(cx, |input, cx| input.clean(window, cx));
                            this.open(pubkey, cx);
                        } else {
                            this.error = Some(tr!("Enter another user's 64-digit hex pubkey."));
                            cx.notify();
                        }
                    }
                },
            ),
        ];
        let mut this = Self {
            cache,
            conversations: Vec::new(),
            conversations_scroll: UniformListScrollHandle::new(),
            active: None,
            messages: Vec::new(),
            scroller,
            input,
            attachments,
            peer_input,
            drafts: HashMap::new(),
            uploads: HashMap::new(),
            input_text: None,
            loading_older: false,
            older_exhausted: true,
            error: None,
            delivered_early: HashSet::new(),
            shown: false,
            window_active: window.is_window_active(),
            marked_read: false,
            unacknowledged: HashMap::new(),
            failed: HashSet::new(),
            last_typing_sent: None,
            peer_typing: None,
            _subscriptions: subscriptions,
        };
        this.reload_conversations(cx);
        this
    }

    pub fn reload_conversations(&mut self, cx: &mut Context<Self>) {
        let fetch =
            Node::global(cx).call(|state| async move { api::get_conversations(&state).await });
        cx.spawn(async move |this, cx| match fetch.await {
            Ok(conversations) => {
                let _ = this.update(cx, |this, cx| {
                    this.conversations = conversations;
                    cx.notify();
                });
            }
            Err(e) => log::warn!("loading conversations: {e}"),
        })
        .detach();
    }

    /// The number of unread messages in all conversations.
    pub fn unread(&self) -> usize {
        self.conversations
            .iter()
            .map(|c| c.unread_count as usize)
            .sum()
    }

    /// The pubkey of the peer whose conversation is open.
    pub fn active(&self) -> Option<&Pubkey> {
        self.active.as_ref()
    }

    /// Leave the open conversation if it fills a narrow window, as Back does there.
    /// Returns whether it did.
    pub fn close_if_narrow(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let narrow =
            window.viewport_size().width < TWO_PANES_MIN_WIDTH.to_pixels(window.rem_size());
        if !narrow || self.active.is_none() {
            return false;
        }
        self.close(cx);
        true
    }

    /// Keep the unsent text and attachments of the open conversation as its draft, and
    /// empty the input.
    fn stash_draft(&mut self, cx: &mut Context<Self>) {
        let text = self
            .input_text
            .take()
            .unwrap_or_else(|| self.input.read(cx).value().to_string());
        let taken = self
            .attachments
            .update(cx, |attachments, cx| attachments.take(cx));
        if let Some(peer) = self.active.clone()
            && taken.uploading > 0
        {
            self.uploads.insert(taken.epoch, (peer, taken.uploading));
        }
        let media = taken.media;
        self.input_text = Some(String::new());
        if let Some(peer) = self.active.clone()
            && (!text.trim().is_empty() || !media.is_empty())
        {
            self.drafts.insert(peer, (text, media));
            return;
        }
        crate::attachments::discard_media(media, cx);
    }

    /// A file still being added when its conversation's draft was stashed was added:
    /// it joins that draft, or the attachments if the conversation is open again.
    fn late_attachment(&mut self, late: &Late, cx: &mut Context<Self>) {
        let Some((peer, left)) = self.uploads.get_mut(&late.epoch) else {
            crate::attachments::discard_media(late.attachment.iter().cloned().collect(), cx);
            return;
        };
        let peer = peer.clone();
        *left -= 1;
        if *left == 0 {
            self.uploads.remove(&late.epoch);
        }
        let Some(attachment) = late.attachment.clone() else {
            return;
        };
        if self.active.as_ref() == Some(&peer) {
            self.attachments
                .update(cx, |attachments, cx| attachments.adopt(attachment, cx));
            return;
        }
        let (_, media) = self.drafts.entry(peer).or_default();
        if media.len() < MAX_MEDIA_COUNT {
            media.push(attachment);
        } else {
            crate::attachments::discard_media(vec![attachment], cx);
        }
    }

    /// Leave the open conversation.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.stash_draft(cx);
        self.active = None;
        self.messages.clear();
        self.unacknowledged.clear();
        self.failed.clear();
        self.peer_typing = None;
        self.error = None;
        cx.notify();
    }

    /// Ask whether to delete the open conversation, then delete it
    /// (`api::delete_conversation`) and go back to the list.
    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = self.active.clone() else {
            return;
        };
        let name = self.cache.read(cx).display_name(&peer);
        let (delete, cancel) = (tr!("Delete"), tr!("Cancel"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Delete this conversation?"),
            Some(&tr!(
                "Its messages are deleted from this device and from your other devices. \
                 {name} keeps their copy. This cannot be undone.",
                name = name
            )),
            &[delete.as_ref(), cancel.as_ref()],
            cx,
        );
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let target = peer.clone();
            let result = node
                .call(move |state| async move { api::delete_conversation(&state, target).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        if this.active.as_ref() == Some(&peer) {
                            this.close(cx);
                        }
                    }
                    Err(e) => this.error = Some(tr!("Deleting failed: {error}", error = e)),
                }
                this.reload_conversations(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the conversation with `peer` at its newest messages.
    pub fn open(&mut self, peer: Pubkey, cx: &mut Context<Self>) {
        if self.active.as_ref() != Some(&peer) {
            self.stash_draft(cx);
            let (text, media) = self.drafts.remove(&peer).unwrap_or_default();
            self.input_text = Some(text);
            self.attachments
                .update(cx, |attachments, cx| attachments.restore(media, cx));
        }
        self.active = Some(peer.clone());
        self.messages.clear();
        self.older_exhausted = true;
        self.loading_older = false;
        self.marked_read = false;
        self.unacknowledged.clear();
        self.failed.clear();
        self.last_typing_sent = None;
        self.peer_typing = None;
        self.error = None;
        self.scroller
            .update(cx, |scroller, cx| scroller.reset(0, cx));
        self.cache
            .update(cx, |cache, cx| cache.load_profiles([peer.clone()], cx));
        let fetch = Node::global(cx).call(move |state| async move {
            let messages =
                api::get_dm_messages(&state, peer.clone(), Some(PAGE_SIZE), None, None).await?;
            let failed = api::get_failed_dm_ids(&state, peer).await?;
            Ok((messages, failed))
        });
        let peer = self.active.clone();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.active != peer {
                    return;
                }
                match result {
                    Ok((messages, failed)) => {
                        this.older_exhausted = messages.len() < PAGE_SIZE;
                        this.load_images(&messages, cx);
                        // Own messages the node gave up on, and ones still queued, such as
                        // ones from an earlier session.
                        let own = Node::global(cx).pubkey().clone();
                        let failed: HashSet<Id> = failed.into_iter().collect();
                        for message in &messages {
                            if failed.contains(&message.id) {
                                continue;
                            }
                            if message.from_pubkey == own && !message.delivered && !message.read {
                                this.await_acknowledgement(&message.id, message.timestamp, cx);
                            }
                        }
                        this.failed = failed;
                        this.messages = messages;
                        let count = this.messages.len();
                        this.scroller
                            .update(cx, |scroller, cx| scroller.reset(count, cx));
                        this.report_read(cx);
                    }
                    Err(e) => this.error = Some(e.to_string().into()),
                }
                this.reload_conversations(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.loading_older || self.older_exhausted {
            return;
        }
        let (Some(peer), Some(oldest)) = (self.active.clone(), self.messages.first()) else {
            return;
        };
        self.loading_older = true;
        let (before, before_id) = (oldest.timestamp, oldest.id.clone());
        let fetch = Node::global(cx).call(move |state| async move {
            api::get_dm_messages(&state, peer, Some(PAGE_SIZE), Some(before), Some(before_id)).await
        });
        let peer = self.active.clone();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                this.loading_older = false;
                if this.active != peer {
                    return;
                }
                match result {
                    Ok(older) => {
                        this.older_exhausted = older.len() < PAGE_SIZE;
                        this.load_images(&older, cx);
                        let count = older.len();
                        this.messages.splice(0..0, older);
                        this.scroller
                            .update(cx, |scroller, cx| scroller.prepend(count, cx));
                    }
                    Err(e) => {
                        // Not asked for again by every frame that shows the top: the
                        // conversation opened again reads them.
                        this.older_exhausted = true;
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Bytes of the message text.
    fn content_bytes(&self, cx: &App) -> usize {
        self.input.read(cx).value().len()
    }

    fn can_send(&self, cx: &App) -> bool {
        !self.attachments.read(cx).is_uploading() && self.content_bytes(cx) <= MAX_MESSAGE_BYTES
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = self.active.clone() else {
            return;
        };
        let content = self.input.read(cx).value().trim().to_string();
        let media = self.attachments.read(cx).media();
        if !self.can_send(cx) || (content.is_empty() && media.is_none()) {
            return;
        }
        self.error = None;
        self.input.update(cx, |input, cx| input.clean(window, cx));
        self.attachments
            .update(cx, |attachments, cx| attachments.clear(cx));
        let sent = (peer.clone(), content.clone(), media.clone());
        let send = Node::global(cx).call(move |state| async move {
            api::send_dm(&state, peer, content, media, None).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = send.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (peer, content, media) = sent;
                // The user may have opened another conversation meanwhile.
                let open = this.active.as_ref() == Some(&peer);
                match result {
                    Ok(mut message) => {
                        message.delivered |= this.delivered_early.remove(&message.id);
                        if open {
                            if !message.delivered {
                                this.await_acknowledgement(&message.id, message.timestamp, cx);
                            }
                            this.push(message, cx);
                        }
                    }
                    Err(e) if open => {
                        this.error = Some(e.to_string().into());
                        // The text and attachments come back, to send again.
                        if this.input.read(cx).value().is_empty() {
                            this.input
                                .update(cx, |input, cx| input.set_value(content, window, cx));
                        }
                        if let Some(media) = media {
                            this.attachments
                                .update(cx, |attachments, cx| attachments.restore(media, cx));
                        }
                    }
                    Err(e) => {
                        // The conversation is no longer open: what was sent becomes its
                        // draft, unless it has one.
                        log::warn!("sending a message to {}: {e}", short_id(&peer));
                        let media = media.unwrap_or_default();
                        match this.drafts.entry(peer) {
                            Entry::Occupied(_) => crate::attachments::discard_media(media, cx),
                            Entry::Vacant(draft) => {
                                draft.insert((content, media));
                            }
                        }
                    }
                }
                this.reload_conversations(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Add a message of the open conversation in its place by timestamp, then id, the
    /// order storage pages them in. A reply can arrive before `send_dm` returns the
    /// message it answers.
    fn push(&mut self, message: StoredMessage, cx: &mut Context<Self>) {
        if self.messages.iter().any(|m| m.id == message.id) {
            return;
        }
        self.load_images(std::slice::from_ref(&message), cx);
        let ix = self
            .messages
            .partition_point(|m| (m.timestamp, &m.id) < (message.timestamp, &message.id));
        self.messages.insert(ix, message);
        self.scroller.update(cx, |scroller, cx| {
            scroller.splice(ix..ix, 1, cx);
        });
    }

    pub fn on_received(&mut self, from: Pubkey, message: StoredMessage, cx: &mut Context<Self>) {
        if self.active.as_ref() == Some(&from) {
            self.peer_typing = None;
            self.push(message, cx);
            self.report_read(cx);
        }
        self.reload_conversations(cx);
        cx.notify();
    }

    /// Show the peer of the open conversation typing for a few seconds.
    pub fn on_typing(&mut self, peer: &Pubkey, cx: &mut Context<Self>) {
        if self.active.as_ref() != Some(peer) {
            return;
        }
        let timer = cx.background_executor().timer(TYPING_DISPLAY);
        self.peer_typing = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                this.peer_typing = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Tell the peer that the user is typing, at most once per `TYPING_SIGNAL_INTERVAL`.
    fn send_typing(&mut self, cx: &mut Context<Self>) {
        let Some(peer) = self.active.clone() else {
            return;
        };
        // Clearing the input after sending is not typing.
        if self.input.read(cx).value().is_empty()
            || self
                .last_typing_sent
                .is_some_and(|sent| sent.elapsed() < TYPING_SIGNAL_INTERVAL)
        {
            return;
        }
        self.last_typing_sent = Some(Instant::now());
        let signal = Node::global(cx).call(move |state| async move {
            api::send_dm_signal(&state, peer, "typing".into(), None).await
        });
        cx.background_spawn(async move {
            if let Err(e) = signal.await {
                log::debug!("sending a typing signal: {e}");
            }
        })
        .detach();
    }

    /// Whether the conversation with `peer` is open on the shown Messages page.
    pub fn is_open(&self, peer: &Pubkey) -> bool {
        self.shown && self.active.as_ref() == Some(peer)
    }

    /// Whether the app shows the Messages page.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        self.report_read(cx);
    }

    /// While the open conversation is on screen in the active window, mark it read and
    /// send the peer a read receipt for the newest of their messages that was unread.
    fn report_read(&mut self, cx: &mut Context<Self>) {
        let Some(peer) = self.active.clone() else {
            return;
        };
        if !self.shown || !self.window_active {
            return;
        }
        let own = Node::global(cx).pubkey().clone();
        let newest_unread = self
            .messages
            .iter()
            .rfind(|m| m.from_pubkey != own && !m.read)
            .map(|m| m.id.clone());
        if newest_unread.is_none() && self.marked_read {
            return;
        }
        self.marked_read = true;
        crate::notifications::conversation_read(&peer, cx);
        for message in &mut self.messages {
            if message.from_pubkey != own {
                message.read = true;
            }
        }
        let mark = Node::global(cx).call(move |state| async move {
            api::mark_dm_read(&state, peer.clone()).await?;
            if let Some(id) = newest_unread {
                api::send_dm_signal(&state, peer, "read".into(), Some(id)).await?;
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let result = mark.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    log::warn!("marking messages read: {e}");
                    this.marked_read = false;
                }
                this.reload_conversations(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Mark the own message `id`, sent at `sent_at` (Unix milliseconds), failed unless it
    /// is acknowledged within `SEND_TIMEOUT` of that time.
    fn await_acknowledgement(&mut self, id: &Id, sent_at: u64, cx: &mut Context<Self>) {
        let waited = Duration::from_millis(now_millis().saturating_sub(sent_at));
        let timer = cx
            .background_executor()
            .timer(SEND_TIMEOUT.saturating_sub(waited));
        let message_id = id.clone();
        let task = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                this.unacknowledged.remove(&message_id);
                this.failed.insert(message_id);
                cx.notify();
            });
        });
        self.unacknowledged.insert(id.clone(), task);
    }

    fn acknowledged(&mut self, id: &Id) {
        self.unacknowledged.remove(id);
        self.failed.remove(id);
    }

    /// The node gave up delivering the own message `message_id` to `peer`: it was refused,
    /// or not delivered for days. It shows failed, with a retry.
    pub fn on_failed(&mut self, peer: &Pubkey, message_id: &Id, cx: &mut Context<Self>) {
        if self.active.as_ref() == Some(peer) {
            self.unacknowledged.remove(message_id);
            self.failed.insert(message_id.clone());
            cx.notify();
        }
    }

    /// Retry the failed message `id`: the node queues it again if it gave up on it
    /// (`api::retry_dm`), and otherwise, as it is still queued, tries its queue now.
    fn retry(&mut self, id: &Id, cx: &mut Context<Self>) {
        self.failed.remove(id);
        self.await_acknowledgement(id, now_millis(), cx);
        let message_id = id.clone();
        let flush = Node::global(cx).call(|state| async move {
            if api::retry_dm(&state, message_id).await.is_err() {
                api::flush_dm_outbox(&state).await?;
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            if let Err(e) = flush.await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(tr!("Retry failed: {error}", error = e));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub fn on_delivered(&mut self, message_id: &Id, cx: &mut Context<Self>) {
        if let Some(message) = self.messages.iter_mut().find(|m| m.id == message_id) {
            message.delivered = true;
            self.acknowledged(message_id);
            cx.notify();
        } else {
            if self.delivered_early.len() >= MAX_DELIVERED_EARLY {
                self.delivered_early.clear();
            }
            self.delivered_early.insert(message_id.clone());
        }
    }

    pub fn on_read(&mut self, message_id: &Id, cx: &mut Context<Self>) {
        let own = Node::global(cx).pubkey().clone();
        if mark_read(&mut self.messages, &own, message_id) {
            let read: Vec<Id> = self
                .unacknowledged
                .keys()
                .chain(&self.failed)
                .filter(|id| self.messages.iter().any(|m| m.id == *id && m.read))
                .cloned()
                .collect();
            for id in read {
                self.acknowledged(&id);
            }
            cx.notify();
        }
    }

    /// Messages of a conversation arrived from another of the user's devices, or (none)
    /// the conversation was deleted there. Arrived messages take their places in an open
    /// conversation, which keeps the older pages loaded and where it is scrolled to.
    pub fn on_synced(
        &mut self,
        peer: Pubkey,
        messages: Vec<StoredMessage>,
        cx: &mut Context<Self>,
    ) {
        if self.active.as_ref() == Some(&peer) {
            if messages.is_empty() {
                self.open(peer, cx);
            } else {
                for message in messages {
                    self.push(message, cx);
                }
                self.report_read(cx);
            }
        }
        self.reload_conversations(cx);
        cx.notify();
    }

    fn load_images(&self, messages: &[StoredMessage], cx: &mut Context<Self>) {
        let images: Vec<_> = messages
            .iter()
            .flat_map(|m| {
                auto_loaded_pictures(&m.media)
                    .map(|(ticket, max_size)| (m.from_pubkey.clone(), ticket, max_size))
            })
            .collect();
        self.cache
            .update(cx, |cache, cx| cache.load_pictures(images, cx));
    }

    fn render_message(&self, ix: usize, view: &Entity<Self>, cx: &App) -> AnyElement {
        let Some(message) = self.messages.get(ix) else {
            return div().into_any_element();
        };
        let own = message.from_pubkey == Node::global(cx).pubkey();
        let tz = TimeZone::system();
        let day = local_date(message.timestamp, &tz);
        let first_of_day = ix
            .checked_sub(1)
            .and_then(|previous| self.messages.get(previous))
            .is_none_or(|previous| local_date(previous.timestamp, &tz) != day);
        let failed =
            own && !message.read && !message.delivered && self.failed.contains(&message.id);
        let time = clock_time(message.timestamp, &tz);
        let status: SharedString = if !own || failed {
            time.into()
        } else if message.read {
            tr!("{time} - read", time = time)
        } else if message.delivered {
            tr!("{time} - delivered", time = time)
        } else {
            tr!("{time} - sending", time = time)
        };
        let meta = h_flex().gap_1().child(status).when(failed, |meta| {
            let view = view.downgrade();
            let id = message.id.clone();
            meta.child("-").child(
                div()
                    .id(SharedString::from(format!("retry-{id}")))
                    .test_support()
                    .cursor_pointer()
                    .text_color(cx.theme().danger)
                    .child(tr!("failed, retry"))
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.retry(&id, cx));
                    }),
            )
        });
        let alignment = if own {
            MessageAlignment::End
        } else {
            MessageAlignment::Start
        };
        let mut bubble = Bubble::new().alignment(alignment).with_variant(if own {
            BubbleVariant::Filled
        } else {
            BubbleVariant::Secondary
        });
        if !message.content.is_empty() {
            bubble = bubble.child(body(
                SharedString::from(format!("dm-{}", message.id)),
                &message.content,
                self.cache.read(cx),
            ));
        }
        for attachment in &message.media {
            bubble = bubble.child(attachment_view(attachment, &self.cache, cx));
        }
        let row = message_row(bubble, meta, own, cx);
        if !first_of_day {
            return row;
        }
        let today = local_date(now_millis(), &tz);
        v_flex()
            .w_full()
            .child(
                div()
                    .id(SharedString::from(format!("day-{}", message.id)))
                    .test_support()
                    .w_full()
                    .flex()
                    .justify_center()
                    .pt_3()
                    .pb_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(day_label(day, today)),
            )
            .child(row)
            .into_any_element()
    }

    /// The conversations in `range`, which the list draws; their users' profiles load.
    fn conversation_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let shown = self.conversations.get(range.clone()).unwrap_or_default();
        let peers: Vec<Pubkey> = shown.iter().map(|c| c.peer_pubkey.clone()).collect();
        self.cache
            .update(cx, |cache, cx| cache.want_profiles(peers, cx));
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let rows = shown.iter().zip(range).map(|(convo, ix)| {
            let peer = convo.peer_pubkey.clone();
            let active = self.active.as_ref() == Some(&peer);
            h_flex()
                .id(("conversation", ix))
                .test_support()
                .w_full()
                .gap_2()
                .px_3()
                .py_2()
                .items_center()
                .cursor_pointer()
                .when(active, |row| row.bg(theme.accent))
                .hover(|row| row.bg(theme.accent))
                .child(avatar(cache, &peer).scaled(Size::Small))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(cache.display_name(&peer)),
                                )
                                .when(convo.last_message_at > 0, |row| {
                                    row.child(
                                        div()
                                            .id(("conversation-time", ix))
                                            .test_support()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .tooltip(date_time_tooltip(convo.last_message_at))
                                            .child(time_ago(convo.last_message_at, cx)),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(if convo.last_message_preview.is_empty() {
                                    tr!("No messages")
                                } else {
                                    convo.last_message_preview.clone().into()
                                }),
                        ),
                )
                .when(convo.unread_count > 0, |row| {
                    row.child(
                        div()
                            .px_2()
                            .rounded_full()
                            .bg(theme.primary)
                            .text_color(theme.primary_foreground)
                            .text_xs()
                            .child(convo.unread_count.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.open(peer.clone(), cx)))
                .into_any_element()
        });
        rows.collect()
    }

    fn render_conversations(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let list = if narrow {
            v_flex().size_full()
        } else {
            v_flex()
                .w(rems(18.75))
                .flex_shrink_0()
                .h_full()
                .border_r_1()
                .border_color(theme.border)
        };
        // Without an open conversation its errors show here, which every layout shows.
        let error = self.error.clone().filter(|_| self.active.is_none());
        list.child(div().p_3().child(Input::new(&self.peer_input)))
            .when_some(error, |list, error| {
                list.child(
                    div()
                        .id("messages-error")
                        .test_support()
                        .px_3()
                        .pb_2()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .id("conversation-list")
                    .test_support()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .when(self.conversations.is_empty(), |list| {
                        list.child(
                            v_flex()
                                .p_3()
                                .gap_1()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(tr!("No conversations yet."))
                                .child(tr!("Paste a public key above, or send a message \
                                     from a user's profile.")),
                        )
                    })
                    .child(
                        uniform_list(
                            "conversations",
                            self.conversations.len(),
                            cx.processor(|this, range, _, cx| this.conversation_rows(range, cx)),
                        )
                        .size_full()
                        .track_scroll(&self.conversations_scroll),
                    )
                    .vertical_scrollbar(&self.conversations_scroll),
            )
    }

    fn render_thread(
        &self,
        peer: &Pubkey,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let bytes = self.content_bytes(cx);
        let can_send = self.can_send(cx);
        let theme = cx.theme();
        let view = cx.entity();
        let thread = MessageScroller::new("dm-thread", self.scroller.clone(), move |ix, _, cx| {
            if ix == 0 {
                // The oldest loaded message is on screen: load the page before it.
                let view = view.downgrade();
                cx.defer(move |cx| {
                    let _ = view.update(cx, |this, cx| this.load_older(cx));
                });
            }
            view.read(cx).render_message(ix, &view, cx)
        })
        .flex_1()
        .min_h_0();
        let cache = self.cache.read(cx);
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                h_flex()
                    .gap_2()
                    .p_3()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .when(narrow, |header| {
                        header.child(
                            Button::new("dm-back")
                                .label(tr!("Back"))
                                .ghost()
                                .label_at_start(Size::Small)
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                        )
                    })
                    .child(author("dm-peer", peer, cache))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(short_id(peer).to_string()),
                    )
                    .child(
                        Button::new("dm-delete")
                            .label(tr!("Delete"))
                            .ghost()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)),
                            ),
                    ),
            )
            .child(thread)
            .when(self.peer_typing.is_some(), |this| {
                this.child(
                    div()
                        .id("dm-typing")
                        .test_support()
                        .px_3()
                        .text_sm()
                        .italic()
                        .text_color(theme.muted_foreground)
                        .child(tr!("{name} is typing...", name = cache.display_name(peer))),
                )
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(div().px_3().text_sm().text_color(theme.danger).child(error))
            })
            .when(bytes > MAX_MESSAGE_BYTES, |this| {
                this.child(
                    div()
                        .id("message-bytes")
                        .test_support()
                        .px_3()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(tr!(
                            "{count}/{limit} bytes",
                            count = bytes,
                            limit = MAX_MESSAGE_BYTES
                        )),
                )
            })
            .child(
                h_flex()
                    .id("message-composer")
                    .gap_2()
                    .p_3()
                    .items_end()
                    .border_t_1()
                    .border_color(theme.border)
                    .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().accent))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        let paths = paths.paths().to_vec();
                        this.attachments
                            .update(cx, |attachments, cx| attachments.add_paths(paths, cx));
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(self.attachments.clone())
                            .child(Textarea::new(&self.input).on_paste({
                                let attachments = self.attachments.clone();
                                move |item, _, cx| take_paste(&attachments, item, cx)
                            })),
                    )
                    .child(
                        Button::new("dm-attach")
                            .label(tr!("Attach"))
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.attachments
                                    .update(cx, |attachments, cx| attachments.pick(cx))
                            })),
                    )
                    .child(
                        Button::new("dm-send")
                            .label(tr!("Send"))
                            .primary()
                            .disabled(!can_send)
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
    }
}

/// Mark every own message up to and including `message_id` read and delivered: a read
/// receipt covers them all. `messages` is in order. Returns whether `message_id` is among
/// them.
fn mark_read(messages: &mut [StoredMessage], own: &Pubkey, message_id: &Id) -> bool {
    let Some(reference) = messages.iter().position(|m| m.id == message_id) else {
        return false;
    };
    for message in &mut messages[..=reference] {
        if message.from_pubkey == own {
            message.delivered = true;
            message.read = true;
        }
    }
    true
}

/// A message row: the bubble above a line of `meta`, both on the right for an own message.
fn message_row(bubble: Bubble, meta: impl IntoElement, own: bool, cx: &App) -> AnyElement {
    v_flex()
        .w_full()
        .px_4()
        .py_1()
        .when(own, |this| this.items_end())
        .child(h_flex().w_full().child(bubble))
        .child(
            div()
                .id("message-meta")
                .test_support()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(meta),
        )
        .into_any_element()
}

impl Render for MessagesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(text) = self.input_text.take() {
            self.input
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
        let narrow =
            window.viewport_size().width < TWO_PANES_MIN_WIDTH.to_pixels(window.rem_size());
        if narrow {
            return match self.active.clone() {
                Some(peer) => self.render_thread(&peer, true, cx).into_any_element(),
                None => self.render_conversations(true, cx).into_any_element(),
            };
        }
        let theme = cx.theme();
        let main = match self.active.clone() {
            Some(peer) => self.render_thread(&peer, false, cx).into_any_element(),
            None => div()
                .flex_1()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(tr!("Choose a conversation, or open one by pubkey."))
                .into_any_element(),
        };
        h_flex()
            .size_full()
            .child(self.render_conversations(false, cx))
            .child(main)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, shows};
    use crate::bridge::UiMessage;
    use crate::cache::Media;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AnyWindowHandle, Bounds, ElementId, Point, TestAppContext, VisualTestContext, WindowBounds,
        WindowOptions, px, size,
    };
    use node::host::AppEvent;
    use protocol::MediaAttachment;
    use protocol::test_util::*;

    struct Row {
        cache: Entity<Cache>,
    }

    impl Render for Row {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let attachment = MediaAttachment {
                hash: BlobHash::default(),
                ticket: "t".into(),
                mime_type: "image/png".into(),
                filename: "landscape.png".into(),
                size: 1,
                poster: None,
            };
            let row = |own: bool| {
                let bubble = Bubble::new()
                    .alignment(if own {
                        MessageAlignment::End
                    } else {
                        MessageAlignment::Start
                    })
                    .child(attachment_view(&attachment, &self.cache, cx));
                div()
                    .id(if own { "mine" } else { "theirs" })
                    .test_support()
                    .child(message_row(bubble, "1m", own, cx))
            };
            v_flex().w(px(300.)).child(row(false)).child(row(true))
        }
    }

    #[gpui_kit::test]
    fn the_meta_line_follows_a_bubble_with_a_narrowed_image(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let opening = cx.update(|cx| {
            let cache = cx.new(|cx| {
                let mut cache = Cache::new(cx);
                cache.insert_media("t".into(), Media::Ready(size(900, 600)));
                cache
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(800.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Row { cache }))
        });
        let window = crate::opened(opening, cx).0;
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            for (scope, own) in [("theirs", false), ("mine", true)] {
                let image = window
                    .within(scope)
                    .find(SharedString::from(format!("image-{}", BlobHash::default())))
                    .bounds();
                let meta = window.within(scope).find("message-meta").bounds();
                assert!(image.size.width < px(480.), "{scope}: {image:?}");
                assert!(
                    meta.top() - image.bottom() < px(30.),
                    "{scope}: image {image:?}, meta {meta:?}"
                );
                assert_eq!(image.right() > px(250.), own, "{scope}: {image:?}");
            }
        })
        .unwrap();
    }

    fn message(id: &Id, from: &str, timestamp: u64) -> StoredMessage {
        StoredMessage {
            id: id.clone(),
            conversation_id: "c".into(),
            from_pubkey: pk(from),
            to_pubkey: pk("to"),
            content: String::new(),
            timestamp,
            media: Vec::new(),
            read: false,
            delivered: false,
            reply_to: None,
        }
    }

    #[test]
    fn a_read_receipt_covers_earlier_own_messages() {
        let mut messages = vec![
            message(&id("a"), "me", 1),
            message(&id("b"), "peer", 2),
            message(&id("c"), "me", 3),
            message(&id("d"), "me", 4),
        ];
        assert!(!mark_read(&mut messages, &pk("me"), &id("x")));
        assert!(messages.iter().all(|m| !m.read));
        assert!(mark_read(&mut messages, &pk("me"), &id("c")));
        let read: Vec<_> = messages.iter().map(|m| (m.read, m.delivered)).collect();
        assert_eq!(
            read,
            [(true, true), (false, false), (true, true), (false, false)]
        );
    }

    /// Run one user action in its own window update, as a platform event would be.
    fn act(
        cx: &mut TestAppContext,
        window: AnyWindowHandle,
        action: impl FnOnce(&mut Window, &mut App),
    ) {
        cx.update_window(window, |_, window, cx| action(window, cx))
            .expect("app window");
        cx.run_until_parked();
    }

    /// The open conversation as (content, read) pairs, oldest first.
    fn thread(view: &Entity<MessagesView>, cx: &TestAppContext) -> Vec<(String, bool)> {
        view.read_with(cx, |view, _| {
            view.messages
                .iter()
                .map(|m| (m.content.clone(), m.read))
                .collect()
        })
    }

    /// Whether `peer` stores its message `content` to the user `to` as read.
    fn read_by_recipient(peer: &TestNode, to: &Pubkey, content: &str) -> bool {
        let to = to.clone();
        let messages = peer.run(move |state| async move {
            api::get_dm_messages(&state, to, None, None, None).await
        });
        messages.iter().any(|m| m.content == content && m.read)
    }

    /// The user "Tess" (the app's node) and "Bea", who follow each other, and the app's
    /// active window with the conversation with Bea open and the input focused.
    fn conversation(
        cx: &mut TestAppContext,
    ) -> (TestNode, TestNode, AnyWindowHandle, Entity<MessagesView>) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let (window, app) = open(cx, node.take_events());
        // The test platform leaves a new window inactive until something activates it.
        act(cx, window, |window, _| window.activate_window());
        let view = app.update(cx, |app, cx| app.show_messages(cx));
        let bea = peer.pubkey();
        view.update(cx, |view, cx| view.open(bea, cx));
        wait_until(cx, |cx| shows(window, "dm-peer", cx));
        let input: ElementId = ("input", view.read_with(cx, |v, _| v.input.entity_id())).into();
        act(cx, window, |window, cx| window.click(input, cx));
        (node, peer, window, view)
    }

    #[gpui_kit::test]
    fn unsent_text_stays_with_its_conversation(cx: &mut TestAppContext) {
        let (_node, peer, window, view) = conversation(cx);
        let text = |cx: &mut TestAppContext| {
            view.read_with(cx, |view, cx| view.input.read(cx).value().to_string())
        };
        act(cx, window, |window, cx| window.input("For Bea only", cx));
        view.update(cx, |view, cx| view.open(pk("other"), cx));
        cx.run_until_parked();
        assert_eq!(text(cx), "");
        view.update(cx, |view, cx| view.open(peer.pubkey(), cx));
        cx.run_until_parked();
        assert_eq!(text(cx), "For Bea only");
    }

    #[gpui_kit::test]
    fn messages_reach_a_peer_and_replies_and_read_receipts_come_back(cx: &mut TestAppContext) {
        let (node, peer, window, view) = conversation(cx);
        let tess = node.pubkey();
        act(cx, window, |window, cx| window.input("Hello Bea", cx));
        act(cx, window, |window, cx| window.press("enter", cx));
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.messages.iter().any(|m| m.delivered))
        });
        let sent = view.read_with(cx, |view, _| view.messages[0].clone());
        assert_eq!(sent.content, "Hello Bea");
        assert!(!sent.read);
        assert!(shows(window, &format!("day-{}", sent.id), cx));
        let sent_id = sent.id.clone();

        let to = tess.clone();
        peer.run(move |state| async move {
            api::send_dm_signal(&state, to, "read".into(), Some(sent.id)).await
        });
        wait_until(cx, |cx| thread(&view, cx) == [("Hello Bea".into(), true)]);

        // The conversation is on screen in the active window: a reply is read at once.
        let to = tess.clone();
        peer.run(move |state| async move {
            api::send_dm(&state, to, "Hi Tess".into(), None, None).await
        });
        wait_until(cx, |cx| thread(&view, cx).len() == 2);
        assert_eq!(thread(&view, cx)[1], ("Hi Tess".into(), true));
        // Both messages are from today: one divider, above the first.
        let reply = view.read_with(cx, |view, _| view.messages[1].id.clone());
        assert!(shows(window, &format!("day-{sent_id}"), cx));
        assert!(!shows(window, &format!("day-{reply}"), cx));
        wait_until(cx, |_| read_by_recipient(&peer, &tess, "Hi Tess"));

        // In an inactive window a message stays unread until the window is active again.
        VisualTestContext::from_window(window, cx).deactivate_window();
        let to = tess.clone();
        peer.run(move |state| async move {
            api::send_dm(&state, to, "Still there?".into(), None, None).await
        });
        wait_until(cx, |cx| thread(&view, cx).len() == 3);
        assert_eq!(thread(&view, cx)[2], ("Still there?".into(), false));
        act(cx, window, |window, _| window.activate_window());
        wait_until(cx, |_| read_by_recipient(&peer, &tess, "Still there?"));
        assert_eq!(thread(&view, cx)[2], ("Still there?".into(), true));
    }

    #[gpui_kit::test]
    fn a_deleted_conversation_leaves_the_list_and_the_device(cx: &mut TestAppContext) {
        let (node, peer, window, view) = conversation(cx);
        let to = node.pubkey();
        peer.run(move |state| async move {
            api::send_dm(&state, to, "Hi Tess".into(), None, None).await
        });
        wait_until(cx, |cx| thread(&view, cx).len() == 1);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.conversations.len() == 1)
        });
        // Its row is as wide as the list, so its time is at the right edge.
        let width = |id: gpui_kit::ElementId, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).bounds().size.width
            })
            .expect("app window")
        };
        assert_eq!(
            width(("conversation", 0usize).into(), cx),
            width("conversation-list".into(), cx)
        );

        // Cancel keeps it.
        click(window, "dm-delete", cx);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(thread(&view, cx).len(), 1);

        click(window, "dm-delete", cx);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Delete");
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| {
                view.active.is_none() && view.conversations.is_empty()
            })
        });
        let conversations = node.run(|state| async move { api::get_conversations(&state).await });
        assert!(conversations.is_empty());
        // Bea keeps her copy.
        let tess = node.pubkey();
        let kept = peer.run(move |state| async move {
            api::get_dm_messages(&state, tess, None, None, None).await
        });
        assert_eq!(kept.len(), 1);
    }

    #[gpui_kit::test]
    fn typing_is_signalled_and_shown_until_it_stops_or_a_message_arrives(cx: &mut TestAppContext) {
        let (node, mut peer, window, view) = conversation(cx);
        let tess = node.pubkey();
        let mut peer_events = peer.take_events();
        act(cx, window, |window, cx| window.input("Hel", cx));
        wait_until(cx, |_| {
            std::iter::from_fn(|| peer_events.try_recv().ok()).any(|message| {
                matches!(message, UiMessage::Event(AppEvent::TypingIndicator { peer }) if peer == tess)
            })
        });

        let typing = |peer: &TestNode| {
            let to = tess.clone();
            peer.run(move |state| async move {
                api::send_dm_signal(&state, to, "typing".into(), None).await
            });
        };
        typing(&peer);
        wait_until(cx, |cx| shows(window, "dm-typing", cx));
        cx.executor().advance_clock(TYPING_DISPLAY);
        assert!(!shows(window, "dm-typing", cx));

        typing(&peer);
        wait_until(cx, |cx| shows(window, "dm-typing", cx));
        let to = tess.clone();
        peer.run(
            move |state| async move { api::send_dm(&state, to, "Done".into(), None, None).await },
        );
        wait_until(cx, |cx| thread(&view, cx).len() == 1);
        assert!(!shows(window, "dm-typing", cx));
    }

    #[gpui_kit::test]
    fn an_unacknowledged_message_fails_after_a_while_and_can_be_retried(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let (window, app) = open(cx, node.take_events());
        let view = app.update(cx, |app, cx| app.show_messages(cx));
        // No device of this user is known, so the message stays queued.
        let stranger = pk("stranger");
        view.update(cx, |view, cx| view.open(stranger.clone(), cx));
        wait_until(cx, |cx| shows(window, "dm-peer", cx));
        let input: ElementId = ("input", view.read_with(cx, |v, _| v.input.entity_id())).into();
        act(cx, window, |window, cx| window.click(input, cx));
        act(cx, window, |window, cx| window.input("Anyone there?", cx));
        act(cx, window, |window, cx| window.press("enter", cx));
        wait_until(cx, |cx| thread(&view, cx).len() == 1);
        let id = view.read_with(cx, |view, _| view.messages[0].id.clone());
        let retry = format!("retry-{id}");
        assert!(!shows(window, &retry, cx));

        cx.executor().advance_clock(SEND_TIMEOUT);
        cx.run_until_parked();
        assert!(shows(window, &retry, cx));

        // Retrying waits for an acknowledgement again.
        click(window, &retry, cx);
        cx.run_until_parked();
        assert!(!shows(window, &retry, cx));
        cx.executor().advance_clock(SEND_TIMEOUT);
        cx.run_until_parked();
        assert!(shows(window, &retry, cx));

        // A delivery notice ends the failure.
        view.update(cx, |view, cx| view.on_delivered(&id, cx));
        assert!(!shows(window, &retry, cx));
        cx.executor().advance_clock(SEND_TIMEOUT);
        cx.run_until_parked();
        assert!(!shows(window, &retry, cx));
    }

    #[gpui_kit::test]
    fn a_file_still_being_added_when_the_conversation_is_left_joins_its_draft(
        cx: &mut TestAppContext,
    ) {
        let (_node, peer, _window, view) = conversation(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = crate::test_node::png_file(dir.path());
        let attachments = view.read_with(cx, |view, _| view.attachments.clone());

        // Another conversation opens before the picture is added.
        attachments.update(cx, |attachments, cx| attachments.add_paths(vec![path], cx));
        view.update(cx, |view, cx| view.open(pk("other"), cx));
        let bea = peer.pubkey();
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| {
                view.drafts
                    .get(&bea)
                    .is_some_and(|(_, media)| media.len() == 1)
            })
        });
        assert!(attachments.read_with(cx, |attachments, _| attachments.media().is_none()));

        view.update(cx, |view, cx| view.open(bea.clone(), cx));
        let media = attachments.read_with(cx, |attachments, _| attachments.media());
        assert_eq!(media.map(|media| media.len()), Some(1));
    }

    #[gpui_kit::test]
    fn a_picked_picture_reaches_the_peer(cx: &mut TestAppContext) {
        let (node, peer, window, view) = conversation(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = crate::test_node::png_file(dir.path());

        let attachments = view.read_with(cx, |view, _| view.attachments.clone());
        attachments.update(cx, |attachments, cx| attachments.pick(cx));
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        wait_until(cx, |cx| {
            attachments.read_with(cx, |attachments, _| attachments.media().is_some())
        });
        cx.run_until_parked();
        // A picked path on the desktop is the user's own file.
        assert!(path.exists());

        // Enter sends the picture without text.
        act(cx, window, |window, cx| window.press("enter", cx));
        wait_until(cx, |cx| thread(&view, cx).len() == 1);
        assert!(attachments.read_with(cx, |attachments, _| attachments.media().is_none()));
        let tess = node.pubkey();
        wait_until(cx, |_| {
            let from = tess.clone();
            let received = peer.run(move |state| async move {
                api::get_dm_messages(&state, from, None, None, None).await
            });
            received
                .first()
                .is_some_and(|m| m.media.len() == 1 && m.media[0].mime_type == "image/png")
        });
    }
}
