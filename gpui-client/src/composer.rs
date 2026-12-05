use crate::cache::Cache;
use crate::node::Node;
use crate::post::{attachment_view, avatar};
use crate::util::mention_query;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{
    Enter, Escape, InputEvent, MoveDown, MoveUp, Textarea, TextareaState,
};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    PathPromptOptions, Render, SharedString, StatefulInteractiveElement, Styled, Subscription,
    TestSupportExt, Window, deferred, div, prelude::*, px,
};
use proscenium_core::api;
use proscenium_types::{MediaAttachment, Post, short_id};
use std::ops::Range;

/// Most users shown in the mention list.
const MAX_CANDIDATES: usize = 8;

pub enum ComposerEvent {
    Posted(Post),
}

/// The `@` query at the cursor and the users that match it.
struct MentionPopup {
    range: Range<usize>,
    candidates: Vec<String>,
    selected: usize,
}

/// Writes a post. Typing `@` lists followed users and followers by name; choosing one
/// inserts `@<pubkey>`, the format `proscenium_types::parse_mentions` reads.
pub struct Composer {
    input: Entity<TextareaState>,
    cache: Entity<Cache>,
    attachments: Vec<MediaAttachment>,
    /// Pubkeys offered for mentions: follows and followers.
    users: Vec<String>,
    popup: Option<MentionPopup>,
    posting: bool,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .submit_on_enter(true)
                .placeholder("What's happening? Type @ to mention someone.")
        });
        let subscriptions = vec![
            cx.subscribe_in(&input, window, Self::on_input_event),
            cx.observe(&cache, |_, _, cx| cx.notify()),
        ];
        Self {
            input,
            cache,
            attachments: Vec::new(),
            users: Vec::new(),
            popup: None,
            posting: false,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// Set the users offered for mentions, in the order they are listed.
    pub fn set_users(&mut self, users: Vec<String>, cx: &mut Context<Self>) {
        self.users = users;
        self.update_popup(cx);
    }

    fn on_input_event(
        &mut self,
        _: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => self.update_popup(cx),
            InputEvent::PressEnter { shift: false, .. } => self.submit(window, cx),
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
            let candidates: Vec<String> = self
                .users
                .iter()
                .filter(|pubkey| {
                    pubkey.starts_with(&query)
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

    fn attach(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            let paths = match paths.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(format!("file picker failed: {e}").into());
                        cx.notify();
                    });
                    return;
                }
            };
            for path in paths {
                let added = node
                    .call(move |state| async move { api::add_blob_from_file(&state, &path).await })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    match added {
                        Ok(attachment) => {
                            let (ticket, mime_type) =
                                (attachment.ticket.clone(), attachment.mime_type.clone());
                            this.cache.update(cx, |cache, cx| {
                                cache.load_image(ticket, Some(mime_type), None, cx)
                            });
                            this.attachments.push(attachment);
                        }
                        Err(e) => this.error = Some(e.to_string().into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.input.read(cx).value().trim().to_string();
        if self.posting || (content.is_empty() && self.attachments.is_empty()) {
            return;
        }
        self.posting = true;
        self.error = None;
        let media = (!self.attachments.is_empty()).then(|| self.attachments.clone());
        let create = Node::global(cx).call(move |state| async move {
            api::create_post(&state, content, media, None, None, None, None).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = create.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.posting = false;
                match result {
                    Ok(post) => {
                        this.input.update(cx, |input, cx| input.clean(window, cx));
                        this.attachments.clear();
                        this.popup = None;
                        cx.emit(ComposerEvent::Posted(post));
                    }
                    Err(e) => this.error = Some(e.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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
                .child(avatar(cache, pubkey).xsmall())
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
                .w(px(320.))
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
            .child(Textarea::new(&self.input))
            .children(popup);

        let attachments = self
            .attachments
            .iter()
            .enumerate()
            .map(|(ix, attachment)| {
                v_flex()
                    .gap_1()
                    .child(attachment_view(attachment, &self.cache, cx))
                    .child(
                        Button::new(("remove-attachment", ix))
                            .label("Remove")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if ix < this.attachments.len() {
                                    this.attachments.remove(ix);
                                    cx.notify();
                                }
                            })),
                    )
            })
            .collect::<Vec<_>>();

        v_flex()
            .w_full()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(theme.border)
            .child(editor)
            .when(!attachments.is_empty(), |this| {
                this.child(h_flex().flex_wrap().gap_2().children(attachments))
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        Button::new("attach")
                            .label("Attach images")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.attach(cx))),
                    )
                    .child(
                        Button::new("post")
                            .label("Post")
                            .primary()
                            .loading(self.posting)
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
        WindowBounds, WindowOptions, size,
    };
    use proscenium_types::Profile;

    fn pubkey(digit: char) -> String {
        digit.to_string().repeat(64)
    }

    fn profile(name: &str) -> Profile {
        Profile {
            display_name: name.into(),
            bio: String::new(),
            avatar_hash: None,
            avatar_ticket: None,
            visibility: Default::default(),
            updated_at: 0,
            signature: String::new(),
        }
    }

    /// A composer in a headless window, offering the given users for mentions. Returns
    /// the window, the composer and the id of its text area.
    fn mount(
        cx: &mut TestAppContext,
        users: &[(String, &str)],
    ) -> (AnyWindowHandle, Entity<Composer>, ElementId) {
        cx.update(gpui_kit::init);
        let (window, composer) = cx.update(|cx| {
            let cache = cx.new(|_| Cache::new());
            cache.update(cx, |cache, cx| {
                for (pubkey, name) in users {
                    cache.insert_profile(pubkey.clone(), profile(name), cx);
                }
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(600.), px(400.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Composer::new(cache, window, cx))
            })
            .expect("open test window")
        });
        let pubkeys = users.iter().map(|(pubkey, _)| pubkey.clone()).collect();
        composer.update(cx, |composer, cx| composer.set_users(pubkeys, cx));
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
}
