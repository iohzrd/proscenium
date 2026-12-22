use crate::align::AlignLabel;
use crate::attachments::{Attachments, take_paste};
use crate::bridge::Node;
use crate::cache::Cache;
use crate::post::avatar;
use crate::scale::ScaledAvatar;
use crate::translate::{tr, tr_as};
use crate::util::mention_query;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{
    Enter, Escape, InputEvent, MoveDown, MoveUp, Textarea, TextareaState,
};
use gpui_kit::component::{ActiveTheme, Disableable, Size, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, ExternalPaths, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription,
    TestSupportExt, Window, deferred, div, prelude::*, rems,
};
use node::api;
use protocol::validation::MAX_POST_CONTENT_LEN;
use protocol::{Id, Post, Pubkey, short_id};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

/// Most users shown in the mention list.
const MAX_CANDIDATES: usize = 8;
/// Enter posts, and Shift+Enter breaks the line. Not on Android, whose keyboards have no
/// Shift+Enter: there the enter key breaks the line and the Post button posts.
const SUBMIT_ON_ENTER: bool = !cfg!(target_os = "android");

pub enum ComposerEvent {
    Posted(Box<Post>),
    /// The user closed a reply or quote composer.
    Cancelled,
}

/// The post a reply or a quote is about.
#[derive(Clone, PartialEq, Eq)]
pub enum ComposeTarget {
    Reply {
        id: Id,
        author: Pubkey,
    },
    /// A quote with no text and no attachments is a repost.
    Quote {
        id: Id,
        author: Pubkey,
    },
}

/// The `@` query at the cursor and the users that match it.
struct MentionPopup {
    range: Range<usize>,
    candidates: Vec<Pubkey>,
    selected: usize,
}

/// The stored copy of the text being written (`api::Draft`).
struct DraftCopy {
    of: api::Draft,
    /// The text the node holds, as far as known: what was read or last written.
    stored: String,
    /// A write is on its way to the node.
    saving: bool,
    /// The text as it changed while a write was on its way: the write's task writes it
    /// next, even once the composer is gone (closed, or Cancel's cleared text).
    next: Rc<RefCell<Option<String>>>,
}

/// Writes a post, a reply or a quote. Typing `@` lists followed users and followers by
/// name; choosing one inserts `@<pubkey>`, the format `protocol::parse_mentions`
/// reads.
///
/// The node keeps the text as a draft while it is written, so that it is there again
/// after the composer or the app closed: the same composer opened again starts with it.
/// Posting removes the draft, and so does Cancel. Attachments are not kept.
pub struct Composer {
    input: Entity<TextareaState>,
    cache: Entity<Cache>,
    target: Option<ComposeTarget>,
    /// A reply or quote composer offers Cancel unless it stays open for good.
    cancellable: bool,
    attachments: Entity<Attachments>,
    popup: Option<MentionPopup>,
    posting: bool,
    error: Option<SharedString>,
    draft: DraftCopy,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(
        cache: Entity<Cache>,
        target: Option<ComposeTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = match target {
            None => tr!("What's happening? Type @ to mention someone."),
            Some(ComposeTarget::Reply { .. }) => tr!("Write a reply..."),
            Some(ComposeTarget::Quote { .. }) => tr!("Add your commentary (optional)..."),
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .submit_on_enter(SUBMIT_ON_ENTER)
                .placeholder(placeholder)
        });
        let attachments = cx.new(|cx| Attachments::new(cache.clone(), cx));
        let subscriptions = vec![
            cx.subscribe_in(&input, window, Self::on_input_event),
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.observe(&attachments, |_, _, cx| cx.notify()),
        ];
        let draft = DraftCopy {
            of: match &target {
                None => api::Draft::Post,
                Some(ComposeTarget::Reply { id, .. }) => api::Draft::Reply(id.clone()),
                Some(ComposeTarget::Quote { id, .. }) => api::Draft::Quote(id.clone()),
            },
            stored: String::new(),
            saving: false,
            next: Rc::default(),
        };
        let this = Self {
            input,
            cache,
            target,
            cancellable: true,
            attachments,
            popup: None,
            posting: false,
            error: None,
            draft,
            _subscriptions: subscriptions,
        };
        this.restore_draft(window, cx);
        this
    }

    /// Start with the text the node kept, unless the user typed in the meantime.
    fn restore_draft(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = cx.try_global::<Node>().cloned() else {
            return;
        };
        let of = self.draft.of.clone();
        let read = node.call(move |state| async move { api::get_draft(&state, of).await });
        cx.spawn_in(window, async move |this, cx| {
            let text = match read.await {
                Ok(Some(text)) => text,
                Ok(None) => return,
                Err(e) => return log::warn!("reading a draft: {e}"),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.input.read(cx).value().is_empty() {
                    return;
                }
                this.draft.stored = text.clone();
                this.input
                    .update(cx, |input, cx| input.set_value(text, window, cx));
                cx.notify();
            });
        })
        .detach();
    }

    /// Have the node keep the text as it is now. One write is on its way at a time, and
    /// a change during it is written after it, so the node ends with the latest text. The
    /// writes do not need the composer, so the last one is made after it closes too.
    fn save_draft(&mut self, cx: &mut Context<Self>) {
        let Some(node) = cx.try_global::<Node>().cloned() else {
            return;
        };
        let text = self.input.read(cx).value().to_string();
        if self.draft.saving {
            *self.draft.next.borrow_mut() = Some(text);
            return;
        }
        if text == self.draft.stored {
            return;
        }
        self.draft.saving = true;
        let (of, next) = (self.draft.of.clone(), self.draft.next.clone());
        cx.spawn(async move |this, cx| {
            let mut text = text;
            let mut stored = None;
            loop {
                let (of, content) = (of.clone(), text.clone());
                let save = node
                    .call(move |state| async move { api::save_draft(&state, of, content).await });
                match save.await {
                    Ok(()) => stored = Some(text.clone()),
                    Err(e) => log::warn!("keeping a draft: {e}"),
                }
                let following = next.borrow_mut().take();
                match following {
                    Some(following) if stored.as_ref() != Some(&following) => text = following,
                    _ => break,
                }
            }
            let _ = this.update(cx, |this, _| {
                this.draft.saving = false;
                if let Some(stored) = stored {
                    this.draft.stored = stored;
                }
            });
        })
        .detach();
    }

    /// Close the composer at the user's request, which discards what they wrote.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.clean(window, cx));
        self.attachments
            .update(cx, |attachments, cx| attachments.discard(cx));
        self.save_draft(cx);
        cx.emit(ComposerEvent::Cancelled);
    }

    /// Leave out Cancel, for a composer that is always shown.
    pub fn permanent(mut self) -> Self {
        self.cancellable = false;
        self
    }

    #[cfg(test)]
    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn target(&self) -> Option<&ComposeTarget> {
        self.target.as_ref()
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn on_input_event(
        &mut self,
        _: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.update_popup(cx);
                self.save_draft(cx);
                // The byte count changed.
                cx.notify();
            }
            InputEvent::PressEnter {
                shift: false,
                secondary,
            } if SUBMIT_ON_ENTER || *secondary => self.submit(window, cx),
            _ => {}
        }
    }

    fn update_popup(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = {
            let input = self.input.read(cx);
            (input.value(), input.cursor())
        };
        self.popup = mention_query(&text, cursor).and_then(|(range, query)| {
            let query = query.to_lowercase();
            let cache = self.cache.read(cx);
            let candidates: Vec<Pubkey> = cache
                .mention_users()
                .iter()
                .filter(|pubkey| {
                    pubkey.to_string().starts_with(&query)
                        || cache.display_name(pubkey).to_lowercase().contains(&query)
                })
                .take(MAX_CANDIDATES)
                .cloned()
                .collect();
            (!candidates.is_empty()).then_some(MentionPopup {
                range,
                candidates,
                selected: 0,
            })
        });
        cx.notify();
    }

    fn move_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.popup {
            let count = popup.candidates.len();
            popup.selected = if down {
                (popup.selected + 1) % count
            } else {
                (popup.selected + count - 1) % count
            };
            cx.notify();
        }
    }

    fn accept_mention(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = self.popup.take() else {
            return;
        };
        let Some(pubkey) = popup.candidates.get(index) else {
            return;
        };
        let mention = format!("@{pubkey} ");
        self.input.update(cx, |input, cx| {
            input.set_selected_range(popup.range, cx);
            input.replace(mention, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.input.read(cx).value().trim().to_string();
        let media = self.attachments.read(cx).media();
        let quote = matches!(self.target, Some(ComposeTarget::Quote { .. }));
        if !self.can_submit(cx) || (content.is_empty() && media.is_none() && !quote) {
            return;
        }
        self.posting = true;
        self.error = None;
        let mut new = api::NewPost {
            content,
            media: media.unwrap_or_default(),
            ..Default::default()
        };
        match self.target.clone() {
            None => {}
            Some(ComposeTarget::Reply { id, author }) => {
                new.reply_to = Some(id);
                new.reply_to_author = Some(author);
            }
            Some(ComposeTarget::Quote { id, author }) => {
                new.quote_of = Some(id);
                new.quote_of_author = Some(author);
            }
        }
        let create =
            Node::global(cx).call(move |state| async move { api::create_post(&state, new).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = create.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.posting = false;
                match result {
                    Ok(post) => {
                        this.input.update(cx, |input, cx| input.clean(window, cx));
                        this.save_draft(cx);
                        this.attachments
                            .update(cx, |attachments, cx| attachments.clear(cx));
                        this.popup = None;
                        cx.emit(ComposerEvent::Posted(Box::new(post)));
                    }
                    Err(e) => this.error = Some(e.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Bytes of the text, which the node limits to `MAX_POST_CONTENT_LEN`.
    fn content_bytes(&self, cx: &App) -> usize {
        self.input.read(cx).value().len()
    }

    fn can_submit(&self, cx: &App) -> bool {
        !self.posting
            && !self.attachments.read(cx).is_uploading()
            && self.content_bytes(cx) <= MAX_POST_CONTENT_LEN
    }

    fn render_popup(
        &self,
        popup: &MentionPopup,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let rows = popup.candidates.iter().enumerate().map(|(ix, pubkey)| {
            h_flex()
                .id(("mention", ix))
                .test_support()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_sm()
                .items_center()
                .cursor_pointer()
                .when(ix == popup.selected, |row| {
                    row.bg(theme.accent).text_color(theme.accent_foreground)
                })
                .hover(|row| row.bg(theme.accent))
                .child(avatar(cache, pubkey).scaled(Size::XSmall))
                .child(div().text_sm().child(cache.display_name(pubkey)))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(short_id(pubkey).to_string()),
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.accept_mention(ix, window, cx)),
                )
        });
        deferred(
            v_flex()
                .id("mention-popup")
                .test_support()
                .absolute()
                .top_full()
                .left_0()
                .mt_1()
                .w(rems(20.))
                .p_1()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .shadow_lg()
                .children(rows),
        )
        .with_priority(1)
    }
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let heading = self.target.as_ref().map(|target| {
            let cache = self.cache.read(cx);
            let text = match target {
                ComposeTarget::Reply { author, .. } => {
                    tr!("Replying to {name}", name = cache.display_name(author))
                }
                ComposeTarget::Quote { author, .. } => {
                    tr!("Quoting {name}", name = cache.display_name(author))
                }
            };
            h_flex()
                .justify_between()
                .items_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
                .when(self.cancellable, |this| {
                    this.child(
                        Button::new("cancel-compose")
                            .label(tr!("Cancel"))
                            .ghost()
                            .label_at_end(Size::XSmall)
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                })
        });
        let submit_label = match self.target {
            None => tr_as!("the button that publishes", "Post"),
            Some(ComposeTarget::Reply { .. }) => tr!("Reply"),
            Some(ComposeTarget::Quote { .. }) => tr!("Quote"),
        };
        let popup = self
            .popup
            .as_ref()
            .map(|popup| self.render_popup(popup, cx));

        // While the mention list is open, the arrow keys, Enter and Escape operate it.
        // Capture-phase handlers run before the text area's own.
        let editor = div()
            .relative()
            .w_full()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.popup.is_some() {
                    this.move_selection(false, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.popup.is_some() {
                    this.move_selection(true, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                if let Some(popup) = &this.popup {
                    let selected = popup.selected;
                    this.accept_mention(selected, window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.popup.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(Textarea::new(&self.input).on_paste({
                let attachments = self.attachments.clone();
                move |item, _, cx| take_paste(&attachments, item, cx)
            }))
            .children(popup);
        let bytes = self.content_bytes(cx);
        let count_color = if bytes > MAX_POST_CONTENT_LEN {
            theme.danger
        } else if bytes * 10 > MAX_POST_CONTENT_LEN * 9 {
            theme.warning
        } else {
            theme.muted_foreground
        };
        let can_submit = self.can_submit(cx);

        v_flex()
            .id("composer")
            .test_support()
            .w_full()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(theme.border)
            .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().accent))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let paths = paths.paths().to_vec();
                this.attachments
                    .update(cx, |attachments, cx| attachments.add_paths(paths, cx));
            }))
            .children(heading)
            .child(editor)
            .child(
                h_flex()
                    .justify_between()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if SUBMIT_ON_ENTER {
                        tr!("Shift+Enter for a new line")
                    } else {
                        SharedString::default()
                    })
                    .child(
                        div()
                            .id("content-bytes")
                            .test_support()
                            .text_color(count_color)
                            .child(tr!(
                                "{count}/{limit} bytes",
                                count = bytes,
                                limit = MAX_POST_CONTENT_LEN
                            )),
                    ),
            )
            .child(self.attachments.clone())
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        Button::new("attach")
                            .label(tr!("Attach"))
                            .ghost()
                            .label_at_start(Size::Medium)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.attachments
                                    .update(cx, |attachments, cx| attachments.pick(cx))
                            })),
                    )
                    .child(
                        Button::new("post")
                            .label(submit_label)
                            .primary()
                            .loading(self.posting)
                            .disabled(!can_submit)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::{TestInput, TestWindowExt};
    use gpui_kit::{
        AnyWindowHandle, App, Bounds, ElementId, ElementInputHandler, Point, TestAppContext,
        WindowBounds, WindowOptions, px, size,
    };
    use protocol::Profile;
    use protocol::test_util::*;

    fn pubkey(name: char) -> Pubkey {
        pk(&name.to_string())
    }

    fn profile(name: &str) -> Profile {
        Profile {
            display_name: name.into(),
            bio: String::new(),
            avatar_hash: None,
            avatar_ticket: None,
            visibility: Default::default(),
            updated_at: 0,
            signature: Signature::default(),
        }
    }

    /// A composer in a headless window, offering the given users for mentions. Returns
    /// the window, the composer and the id of its text area.
    fn mount(
        cx: &mut TestAppContext,
        users: &[(Pubkey, &str)],
    ) -> (AnyWindowHandle, Entity<Composer>, ElementId) {
        cx.update(gpui_kit::init);
        open(cx, users, None)
    }

    /// `mount` for a composer of `target`, once GPUI's components are set up.
    fn open(
        cx: &mut TestAppContext,
        users: &[(Pubkey, &str)],
        target: Option<ComposeTarget>,
    ) -> (AnyWindowHandle, Entity<Composer>, ElementId) {
        let opening = cx.update(|cx| {
            let cache = cx.new(Cache::new);
            cache.update(cx, |cache, cx| {
                for (pubkey, name) in users {
                    cache.insert_profile(pubkey.clone(), profile(name), cx);
                }
                let pubkeys = users.iter().map(|(pubkey, _)| pubkey.clone()).collect();
                cache.set_mention_users(pubkeys, cx);
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(600.), px(400.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Composer::new(cache, target, window, cx))
            })
        });
        let (window, composer) = crate::opened(opening, cx);
        let input_id = ("input", composer.read_with(cx, |c, _| c.input.entity_id())).into();
        (window, composer, input_id)
    }

    fn text(composer: &Entity<Composer>, cx: &App) -> String {
        composer.read(cx).input.read(cx).value().to_string()
    }

    /// Run one user action in its own window update, as a platform event would be, so the
    /// events it emits are delivered before the next action.
    fn act<R>(
        cx: &mut TestAppContext,
        window: AnyWindowHandle,
        action: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let result = cx
            .update_window(window, |_, window, cx| action(window, cx))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        result
    }

    fn shown(cx: &mut TestAppContext, window: AnyWindowHandle, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        act(cx, window, |window, _| window.try_find(id).is_some())
    }

    #[gpui_kit::test]
    fn typing_at_lists_matching_users_and_enter_inserts_the_pubkey(cx: &mut TestAppContext) {
        let (bea, carl) = (pubkey('b'), pubkey('c'));
        let (window, composer, input) =
            mount(cx, &[(bea.clone(), "Bea Demo"), (carl.clone(), "Carl")]);
        act(cx, window, |window, cx| window.click(input.clone(), cx));
        act(cx, window, |window, cx| window.input("hi @be", cx));
        assert!(shown(cx, window, "mention-popup"));
        assert!(shown(cx, window, ("mention", 0usize)));
        assert!(!shown(cx, window, ("mention", 1usize)));

        act(cx, window, |window, cx| window.press("enter", cx));
        assert_eq!(cx.read(|cx| text(&composer, cx)), format!("hi @{bea} "));
        assert!(!shown(cx, window, "mention-popup"));

        // A bare `@` lists every user; the arrow keys move the selection.
        act(cx, window, |window, cx| window.input("and @", cx));
        assert!(shown(cx, window, ("mention", 1usize)));
        act(cx, window, |window, cx| window.press("down", cx));
        act(cx, window, |window, cx| window.press("enter", cx));
        assert_eq!(
            cx.read(|cx| text(&composer, cx)),
            format!("hi @{bea} and @{carl} ")
        );
    }

    /// The node keeps the text being written: a composer opened later starts with it,
    /// until it is posted. A reply has a draft of its own, which Cancel discards.
    #[gpui_kit::test]
    fn unsent_text_is_there_again_when_the_composer_opens(cx: &mut TestAppContext) {
        use crate::test_node::{TestNode, wait_until};
        let node = TestNode::start(cx);
        node.set_profile("Tess");
        let stored = |draft: api::Draft| {
            node.run(move |state| async move { api::get_draft(&state, draft).await })
        };
        let (window, _, input) = mount(cx, &[]);
        act(cx, window, |window, cx| window.click(input.clone(), cx));
        act(cx, window, |window, cx| window.input("half a thought", cx));
        wait_until(cx, |_| {
            stored(api::Draft::Post).as_deref() == Some("half a thought")
        });

        // As after the app was closed: a new composer reads the draft.
        let (window, composer, input) = open(cx, &[], None);
        wait_until(cx, |cx| {
            cx.read(|cx| text(&composer, cx)) == "half a thought"
        });

        // A reply starts empty and keeps its own text, which Cancel removes.
        let replied = id("replied");
        let target = ComposeTarget::Reply {
            id: replied.clone(),
            author: pubkey('b'),
        };
        let (reply_window, reply, reply_input) = open(cx, &[], Some(target.clone()));
        act(cx, reply_window, |window, cx| {
            window.click(reply_input.clone(), cx)
        });
        act(cx, reply_window, |window, cx| window.input("an answer", cx));
        wait_until(cx, |_| {
            stored(api::Draft::Reply(replied.clone())).as_deref() == Some("an answer")
        });
        assert_eq!(stored(api::Draft::Post).as_deref(), Some("half a thought"));
        let (again_window, again, _) = open(cx, &[], Some(target));
        wait_until(cx, |cx| cx.read(|cx| text(&again, cx)) == "an answer");
        act(cx, again_window, |window, cx| {
            window.click("cancel-compose", cx)
        });
        wait_until(cx, |_| stored(api::Draft::Reply(replied.clone())).is_none());
        assert_eq!(cx.read(|cx| text(&reply, cx)), "an answer");

        // Posting removes the draft of the post.
        act(cx, window, |window, cx| window.click(input.clone(), cx));
        act(cx, window, |window, cx| window.press("enter", cx));
        wait_until(cx, |_| stored(api::Draft::Post).is_none());
        assert_eq!(cx.read(|cx| text(&composer, cx)), "");
    }

    #[gpui_kit::test]
    fn escape_closes_the_list_and_shift_enter_adds_a_line(cx: &mut TestAppContext) {
        let (window, composer, input) = mount(cx, &[(pubkey('b'), "Bea Demo")]);
        act(cx, window, |window, cx| window.click(input.clone(), cx));
        act(cx, window, |window, cx| window.input("@b", cx));
        assert!(shown(cx, window, "mention-popup"));
        act(cx, window, |window, cx| window.press("escape", cx));
        assert!(!shown(cx, window, "mention-popup"));
        assert_eq!(cx.read(|cx| text(&composer, cx)), "@b");

        act(cx, window, |window, cx| window.press("shift-enter", cx));
        act(cx, window, |window, cx| window.input("second line", cx));
        assert_eq!(cx.read(|cx| text(&composer, cx)), "@b\nsecond line");
    }

    #[gpui_kit::test]
    fn ime_composition_feeds_the_mention_query(cx: &mut TestAppContext) {
        let taro = pubkey('d');
        let (window, composer, input) =
            mount(cx, &[(pubkey('b'), "Bea Demo"), (taro.clone(), "日本太郎")]);
        let state = composer.read_with(cx, |c, _| c.input.clone());
        act(cx, window, |window, cx| window.click(input.clone(), cx));
        act(cx, window, |window, cx| window.input("@", cx));
        let bounds = act(cx, window, |window, _| window.find(input.clone()).bounds());

        // Marked text is not a change: the list still shows every user.
        let marked = act(cx, window, |window, cx| {
            let mut ime = TestInput::new(ElementInputHandler::new(bounds, state.clone()), window);
            ime.compose_text(None, "にほん", Some(3..3), cx);
            ime.marked_text_range(cx)
        });
        assert_eq!(marked, Some(1..4));
        assert!(shown(cx, window, ("mention", 1usize)));

        let marked = act(cx, window, |window, cx| {
            let mut ime = TestInput::new(ElementInputHandler::new(bounds, state.clone()), window);
            ime.commit_text("日本", cx);
            ime.marked_text_range(cx)
        });
        assert_eq!(marked, None);
        assert_eq!(cx.read(|cx| text(&composer, cx)), "@日本");
        assert!(shown(cx, window, ("mention", 0usize)));
        assert!(!shown(cx, window, ("mention", 1usize)));

        act(cx, window, |window, cx| window.press("enter", cx));
        assert_eq!(cx.read(|cx| text(&composer, cx)), format!("@{taro} "));
    }

    #[gpui_kit::test]
    fn pasted_images_and_dropped_files_become_attachments(cx: &mut TestAppContext) {
        use crate::test_node::{TestNode, png_file, wait_until};
        use gpui_kit::{
            ClipboardItem, ExternalPaths, FileDropEvent, Image, ImageFormat, MouseMoveEvent,
            PlatformInput, point,
        };

        let _node = TestNode::start(cx);
        let (window, composer, input) = mount(cx, &[]);
        let attached = |cx: &mut TestAppContext| {
            composer.read_with(cx, |c, cx| {
                c.attachments
                    .read(cx)
                    .media()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| (m.filename, m.mime_type))
                    .collect::<Vec<_>>()
            })
        };
        act(cx, window, |window, cx| window.click(input.clone(), cx));

        // Text on the clipboard is pasted as text.
        cx.write_to_clipboard(ClipboardItem::new_string("words".into()));
        act(cx, window, |window, cx| window.press("ctrl-v", cx));
        assert_eq!(cx.read(|cx| text(&composer, cx)), "words");
        assert!(attached(cx).is_empty());

        // An image is attached instead.
        let dir = tempfile::tempdir().unwrap();
        let path = png_file(dir.path());
        let png = std::fs::read(&path).unwrap();
        cx.write_to_clipboard(Image::from_bytes(ImageFormat::Png, png).into());
        act(cx, window, |window, cx| window.press("ctrl-v", cx));
        wait_until(cx, |cx| attached(cx).len() == 1);
        assert_eq!(attached(cx)[0], ("pasted.png".into(), "image/png".into()));
        assert_eq!(cx.read(|cx| text(&composer, cx)), "words");

        // So is a file dropped on the composer, after the pointer left the text area.
        let bounds = act(cx, window, |window, _| window.find("composer").bounds());
        let position = bounds.origin + point(px(4.), px(4.));
        act(cx, window, |window, cx| {
            let pointer = MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            };
            window.dispatch_event(PlatformInput::MouseMove(pointer), cx)
        });
        act(cx, window, |window, cx| {
            let paths = ExternalPaths([path.clone()].into_iter().collect());
            let entered = FileDropEvent::Entered { position, paths };
            window.dispatch_event(PlatformInput::FileDrop(entered), cx)
        });
        act(cx, window, |window, cx| {
            let dropped = FileDropEvent::Submit { position };
            window.dispatch_event(PlatformInput::FileDrop(dropped), cx)
        });
        wait_until(cx, |cx| attached(cx).len() == 2);
        assert_eq!(attached(cx)[1], ("dot.png".into(), "image/png".into()));
    }

    #[gpui_kit::test]
    fn text_over_the_limit_is_not_posted(cx: &mut TestAppContext) {
        let (window, composer, _) = mount(cx, &[]);
        let long = "x".repeat(MAX_POST_CONTENT_LEN + 1);
        act(cx, window, |window, cx| {
            composer.update(cx, |c, cx| {
                c.input
                    .update(cx, |input, cx| input.set_value(long, window, cx))
            })
        });
        assert!(shown(cx, window, "content-bytes"));
        assert!(!composer.read_with(cx, |c, cx| c.can_submit(cx)));
        // Submitting does nothing: with no node, posting would fail loudly.
        act(cx, window, |window, cx| {
            composer.update(cx, |c, cx| c.submit(window, cx))
        });
        assert!(!composer.read_with(cx, |c, _| c.posting));
    }
}
