use crate::cache::{Cache, Media};
use crate::node::Node;
use crate::util::is_image;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement,
    PathPromptOptions, Render, SharedString, Styled, Subscription, TestSupportExt, Window, div,
    prelude::*, px,
};
use proscenium_core::api;
use proscenium_types::{Profile, Visibility};

pub enum EditorEvent {
    Saved,
    Cancelled,
}

/// The choices of who sees the user's posts, as in the Svelte visibility picker.
const VISIBILITIES: [(Visibility, &str, &str); 3] = [
    (
        Visibility::Public,
        "Public",
        "Anyone can see your posts and sync your profile.",
    ),
    (
        Visibility::Listed,
        "Listed",
        "Your profile is discoverable, but posts are only shared with approved followers.",
    ),
    (
        Visibility::Private,
        "Private",
        "Only mutual follows can see your posts. You are invisible to servers.",
    ),
];

/// A blob added to the node's store for the avatar.
#[derive(Clone, PartialEq)]
struct AvatarBlob {
    hash: String,
    ticket: String,
}

/// The form for the user's own profile: avatar, display name, bio and visibility, saved
/// with `api::save_my_profile`.
pub struct ProfileEditor {
    pubkey: String,
    cache: Entity<Cache>,
    /// The profile as stored, to tell whether the form changed it.
    stored: Profile,
    name: Entity<InputState>,
    bio: Entity<TextareaState>,
    avatar: Option<AvatarBlob>,
    visibility: Visibility,
    saving: bool,
    uploading: bool,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for ProfileEditor {}

impl ProfileEditor {
    pub fn new(
        pubkey: String,
        stored: Profile,
        cache: Entity<Cache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Anonymous")
                .default_value(stored.display_name.clone())
        });
        let bio = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("Tell the world about yourself...")
                .default_value(stored.bio.clone())
        });
        let avatar = stored
            .avatar_hash
            .clone()
            .zip(stored.avatar_ticket.clone())
            .map(|(hash, ticket)| AvatarBlob { hash, ticket });
        let subscriptions = vec![
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.subscribe(&name, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&bio, |_, _, _: &InputEvent, cx| cx.notify()),
        ];
        Self {
            pubkey,
            cache,
            visibility: stored.visibility,
            stored,
            name,
            bio,
            avatar,
            saving: false,
            uploading: false,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn dirty(&self, cx: &App) -> bool {
        self.name.read(cx).value() != self.stored.display_name.as_str()
            || self.bio.read(cx).value() != self.stored.bio.as_str()
            || self.avatar.as_ref().map(|a| &a.hash) != self.stored.avatar_hash.as_ref()
            || self.visibility != self.stored.visibility
    }

    /// Ask the user for a picture and add it to the node's blob store as the avatar.
    fn pick_avatar(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            let path = match paths.await {
                Ok(Ok(Some(mut paths))) if !paths.is_empty() => paths.swap_remove(0),
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(format!("File picker failed: {e}").into());
                        cx.notify();
                    });
                    return;
                }
                _ => return,
            };
            let _ = this.update(cx, |this, cx| {
                this.uploading = true;
                this.error = None;
                cx.notify();
            });
            let added = node
                .call(move |state| async move { api::add_blob_from_file(&state, &path).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.uploading = false;
                match added {
                    Ok(blob) if is_image(&blob.mime_type) => {
                        let ticket = blob.ticket.clone();
                        this.cache
                            .update(cx, |cache, cx| cache.load_image(ticket, None, cx));
                        this.avatar = Some(AvatarBlob {
                            hash: blob.hash,
                            ticket: blob.ticket,
                        });
                    }
                    Ok(_) => this.error = Some("Choose a picture.".into()),
                    Err(e) => this.error = Some(format!("Upload failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.uploading {
            return;
        }
        self.saving = true;
        self.error = None;
        let name = self.name.read(cx).value().trim().to_string();
        let bio = self.bio.read(cx).value().trim().to_string();
        let (hash, ticket) = self.avatar.clone().map(|a| (a.hash, a.ticket)).unzip();
        let visibility = self.visibility.to_string();
        let save = Node::global(cx).call(move |state| async move {
            api::save_my_profile(&state, name, bio, hash, ticket, visibility).await
        });
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        let pubkey = this.pubkey.clone();
                        this.cache
                            .update(cx, |cache, cx| cache.reload_profile(pubkey, cx));
                        cx.emit(EditorEvent::Saved);
                    }
                    Err(e) => this.error = Some(format!("Saving failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for ProfileEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let name = self.name.read(cx).value();
        let mut preview = Avatar::new().name(if name.trim().is_empty() {
            SharedString::from("You")
        } else {
            name.clone()
        });
        if let Some(Media::Ready(image, _)) =
            self.avatar.as_ref().and_then(|a| cache.media(&a.ticket))
        {
            preview = preview.src(image.clone());
        }
        let label = |text: &'static str| {
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        let avatar = h_flex()
            .gap_3()
            .items_center()
            .child(preview.large())
            .child(
                Button::new("avatar-pick")
                    .label(if self.uploading {
                        "Uploading..."
                    } else if self.avatar.is_some() {
                        "Change"
                    } else {
                        "Upload"
                    })
                    .outline()
                    .small()
                    .disabled(self.uploading)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_avatar(cx))),
            )
            .when(self.avatar.is_some(), |this| {
                this.child(
                    div()
                        .id("avatar-remove")
                        .test_support()
                        .text_sm()
                        .cursor_pointer()
                        .text_color(theme.muted_foreground)
                        .child("Remove")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.avatar = None;
                            cx.notify();
                        })),
                )
            });
        let visibility =
            v_flex()
                .gap_1()
                .children(VISIBILITIES.into_iter().map(|(visibility, title, hint)| {
                    let selected = visibility == self.visibility;
                    v_flex()
                        .id(SharedString::from(format!("visibility-{visibility}")))
                        .test_support()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(if selected {
                            theme.primary
                        } else {
                            theme.border
                        })
                        .cursor_pointer()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(hint),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.visibility = visibility;
                            cx.notify();
                        }))
                }));
        let dirty = self.dirty(cx);
        v_flex()
            .gap_3()
            .max_w(px(560.))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child("Edit profile"),
            )
            .child(label("Avatar"))
            .child(avatar)
            .child(label("Display name"))
            .child(Input::new(&self.name))
            .child(label("Bio"))
            .child(Textarea::new(&self.bio))
            .child(label("Visibility"))
            .child(visibility)
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("profile-cancel")
                            .label("Cancel")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Cancelled))),
                    )
                    .child(
                        Button::new("profile-save")
                            .label(if self.saving { "Saving..." } else { "Save" })
                            .primary()
                            .small()
                            .disabled(self.saving || self.uploading || !dirty)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ProfileView;
    use crate::test_node::{TestNode, png_file, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, size};

    #[gpui_kit::test]
    fn the_own_profile_is_edited_and_saved(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        node.set_profile("Tess");
        let pubkey = node.pubkey();
        let cache = cx.new(|_| Cache::new());
        let (any, view) = cx
            .update(|cx| {
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(600.), px(900.)),
                    })),
                    ..Default::default()
                };
                let (pubkey, cache) = (pubkey.clone(), cache.clone());
                gpui_kit::open_window(options, cx, |_, cx| {
                    cx.new(|cx| ProfileView::new(pubkey, cache, cx))
                })
            })
            .expect("open test window");
        let known =
            |cx: &mut TestAppContext| cache.read_with(cx, |c, _| c.profile(&pubkey).is_some());
        wait_until(cx, known);

        cx.update_window(any, |_, window, cx| {
            view.update(cx, |v, cx| v.edit(window, cx))
        })
        .expect("profile window");
        let editor = view
            .read_with(cx, |v, _| v.editor())
            .expect("the editor is open");
        assert!(!editor.read_with(cx, |e, cx| e.dirty(cx)));
        cx.update_window(any, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor
                    .name
                    .update(cx, |name, cx| name.set_value("Tess Two", window, cx));
                editor
                    .bio
                    .update(cx, |bio, cx| bio.set_value("  Hello there  ", window, cx));
            })
        })
        .expect("profile window");
        cx.update_window(any, |_, window, cx| window.click("visibility-listed", cx))
            .expect("profile window");
        assert!(editor.read_with(cx, |e, cx| e.dirty(cx)));

        let dir = tempfile::tempdir().unwrap();
        let path = png_file(dir.path());
        editor.update(cx, |editor, cx| editor.pick_avatar(cx));
        cx.run_until_parked();
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        wait_until(cx, |cx| editor.read_with(cx, |e, _| e.avatar.is_some()));

        editor.update(cx, |editor, cx| editor.save(cx));
        wait_until(cx, |cx| view.read_with(cx, |v, _| v.editor().is_none()));
        let saved = node
            .run(|state| async move { api::get_my_profile(&state).await })
            .expect("a stored profile");
        assert_eq!(saved.display_name, "Tess Two");
        assert_eq!(saved.bio, "Hello there");
        assert_eq!(saved.visibility, Visibility::Listed);
        assert!(saved.avatar_hash.is_some() && saved.avatar_ticket.is_some());
        wait_until(cx, |cx| {
            cache.read_with(cx, |c, _| c.display_name(&pubkey) == "Tess Two")
        });

        // Removing the avatar saves the profile without one.
        cx.update_window(any, |_, window, cx| {
            view.update(cx, |v, cx| v.edit(window, cx))
        })
        .expect("profile window");
        let editor = view
            .read_with(cx, |v, _| v.editor())
            .expect("the editor is open");
        cx.update_window(any, |_, window, cx| window.click("avatar-remove", cx))
            .expect("profile window");
        editor.update(cx, |editor, cx| editor.save(cx));
        wait_until(cx, |cx| view.read_with(cx, |v, _| v.editor().is_none()));
        let saved = node
            .run(|state| async move { api::get_my_profile(&state).await })
            .expect("a stored profile");
        assert_eq!(saved.avatar_hash, None);
        assert_eq!(saved.display_name, "Tess Two");
    }
}
