use crate::attachments::remove_picked_copy;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::pictures::Fit;
use crate::scale::ScaledAvatar;
use crate::translate::{tr, tr_key};
use crate::util::is_image;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement,
    PathPromptOptions, Render, SharedString, Styled, Subscription, TestSupportExt, Window, div,
    prelude::*, rems,
};
use node::api;
use protocol::{BlobHash, Profile, Pubkey, Signature, Visibility};

pub enum EditorEvent {
    Saved,
    Cancelled,
}

/// The choices of who sees the user's posts.
/// The side, in pixels, an avatar is fitted to before it is added: twice the largest box
/// the app shows one in, for high-density displays.
const AVATAR_SIDE: u32 = 512;
/// An avatar picture of at most this many bytes that fits `AVATAR_SIDE` is added as it is.
const AVATAR_KEPT_BYTES: usize = 512 * 1024;

/// The picture `bytes` fitted to `AVATAR_SIDE` and encoded again, PNG when it has
/// transparency and else JPEG, with its file extension; `None` when it is added as it is
/// (small enough already, or not a picture this can decode, such as an animated one it
/// would stop).
fn fit_avatar(bytes: &[u8]) -> Option<(Vec<u8>, &'static str)> {
    let format = image::guess_format(bytes).ok()?;
    if format == image::ImageFormat::Gif {
        return None;
    }
    let picture = image::load_from_memory_with_format(bytes, format).ok()?;
    let fits = picture.width() <= AVATAR_SIDE && picture.height() <= AVATAR_SIDE;
    if fits && bytes.len() <= AVATAR_KEPT_BYTES {
        return None;
    }
    let picture = if fits {
        picture
    } else {
        picture.resize(
            AVATAR_SIDE,
            AVATAR_SIDE,
            image::imageops::FilterType::Triangle,
        )
    };
    let mut out = Vec::new();
    if picture.color().has_alpha() {
        picture
            .to_rgba8()
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .ok()?;
        Some((out, "png"))
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
            .encode_image(&picture.to_rgb8())
            .ok()?;
        Some((out, "jpg"))
    }
}

/// Add the avatar picture at `path`, fitted first (`fit_avatar`).
async fn add_avatar(
    state: &std::sync::Arc<node::AppState>,
    path: &std::path::Path,
) -> node::error::CmdResult<protocol::MediaAttachment> {
    let read = tokio::fs::read(path).await;
    let fitted = match read {
        Ok(bytes) => tokio::task::spawn_blocking(move || fit_avatar(&bytes))
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };
    let Some((bytes, extension)) = fitted else {
        return api::add_blob_from_file(state, path).await;
    };
    let other = |e: std::io::Error| node::error::AppError::Other(e.to_string());
    let dir = tempfile::tempdir().map_err(other)?;
    let fitted = dir.path().join(format!("avatar.{extension}"));
    tokio::fs::write(&fitted, &bytes).await.map_err(other)?;
    api::add_blob_from_file(state, &fitted).await
}

const VISIBILITIES: [(Visibility, &str, &str); 3] = [
    (
        Visibility::Public,
        tr_key!("Public"),
        tr_key!("Anyone can see your posts and sync your profile."),
    ),
    (
        Visibility::Listed,
        tr_key!("Listed"),
        tr_key!("Your profile is discoverable, but posts are only shared with approved followers."),
    ),
    (
        Visibility::Private,
        tr_key!("Private"),
        tr_key!("Only mutual follows can see your posts. You are invisible to servers."),
    ),
];

/// A blob added to the node's store for the avatar.
#[derive(Clone, PartialEq)]
struct AvatarBlob {
    hash: BlobHash,
    ticket: String,
}

/// The first setup of the profile, on the welcome page: it also offers to add a discovery
/// server and register with it.
struct Setup {
    /// The discovery server offered.
    server: String,
    /// The user's switch position; `None` until changed, so that it follows the
    /// visibility.
    choice: Option<bool>,
    registering: bool,
}

impl Setup {
    /// The server's host, as the form names it.
    fn host(&self) -> &str {
        let rest = self
            .server
            .split_once("://")
            .map_or(self.server.as_str(), |(_, rest)| rest);
        rest.split('/').next().unwrap_or(rest)
    }

    /// Whether to register: servers refuse Private profiles.
    fn register(&self, visibility: Visibility) -> bool {
        visibility != Visibility::Private && self.choice.unwrap_or(true)
    }

    fn hint(&self, visibility: Visibility) -> SharedString {
        let host = self.host();
        match visibility {
            Visibility::Public => tr!(
                "{host} indexes your profile and posts for search, trending and its user directory.",
                host = host
            ),
            Visibility::Listed => tr!(
                "{host} lists your profile in its user directory. Your posts stay with approved followers.",
                host = host
            ),
            Visibility::Private => tr!("Servers do not list Private profiles."),
        }
    }
}

/// The form for the user's own profile: avatar, display name, bio and visibility, saved
/// with `api::save_my_profile`.
pub struct ProfileEditor {
    pubkey: Pubkey,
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
    /// Set for the first setup of the profile.
    setup: Option<Setup>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for ProfileEditor {}

impl ProfileEditor {
    pub fn new(
        pubkey: Pubkey,
        stored: Profile,
        cache: Entity<Cache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr!("Anonymous"))
                .default_value(stored.display_name.clone())
        });
        let bio = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder(tr!("Tell the world about yourself..."))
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
            setup: None,
            _subscriptions: subscriptions,
        }
    }

    /// The form for a profile not yet created, which offers to register with `server`.
    pub fn setup(
        pubkey: Pubkey,
        cache: Entity<Cache>,
        server: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let empty = Profile {
            display_name: String::new(),
            bio: String::new(),
            avatar_hash: None,
            avatar_ticket: None,
            visibility: Visibility::Public,
            updated_at: 0,
            signature: Signature::default(),
        };
        let mut this = Self::new(pubkey, empty, cache, window, cx);
        this.name.update(cx, |name, cx| {
            name.set_placeholder(tr!("Your name"), window, cx)
        });
        this.bio.update(cx, |bio, cx| {
            bio.set_placeholder(tr!("Tell people about yourself (optional)"), window, cx)
        });
        this.setup = Some(Setup {
            server,
            choice: None,
            registering: false,
        });
        this
    }

    /// Whether it saves the profile or adds an avatar picked.
    pub fn busy(&self) -> bool {
        self.saving || self.uploading
    }

    pub fn dirty(&self, cx: &App) -> bool {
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
            prompt: Some(tr!("Choose")),
        });
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            let path = match paths.await {
                Ok(Ok(Some(mut paths))) if !paths.is_empty() => paths.swap_remove(0),
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(tr!("File picker failed: {error}", error = e));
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
                .call({
                    let path = path.clone();
                    move |state| async move { add_avatar(&state, &path).await }
                })
                .await;
            remove_picked_copy(path, cx.background_executor());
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
                    Ok(_) => this.error = Some(tr!("Choose a picture.")),
                    Err(e) => this.error = Some(tr!("Upload failed: {error}", error = e)),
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
        let registration = self
            .setup
            .as_ref()
            .filter(|setup| setup.register(self.visibility))
            .map(|setup| (setup.server.clone(), setup.host().to_string()));
        let node = Node::global(cx);
        let save = node.call({
            let visibility = visibility.clone();
            move |state| async move {
                api::save_my_profile(&state, name, bio, hash, ticket, visibility).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let saved = this.update(cx, |this, cx| {
                match &result {
                    Ok(()) => {
                        let pubkey = this.pubkey.clone();
                        this.cache
                            .update(cx, |cache, cx| cache.reload_profile(pubkey, cx));
                    }
                    Err(e) => {
                        this.saving = false;
                        this.error = Some(tr!("Saving failed: {error}", error = e));
                    }
                }
                cx.notify();
                result.is_ok()
            });
            if !saved.unwrap_or(false) {
                return;
            }
            let mut registered = Ok(());
            if let Some((server, host)) = registration {
                let _ = this.update(cx, |this, cx| {
                    if let Some(setup) = this.setup.as_mut() {
                        setup.registering = true;
                    }
                    cx.notify();
                });
                registered = node
                    .call(move |state| async move {
                        api::add_server(&state, server.clone()).await?;
                        api::register_with_server(&state, server, visibility).await
                    })
                    .await
                    .map_err(|e| {
                        tr!(
                            "Your profile was saved, but registering with {host} failed: {error}. \
                             Try again, or switch the option off to continue.",
                            host = host,
                            error = e
                        )
                    });
            }
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                if let Some(setup) = this.setup.as_mut() {
                    setup.registering = false;
                }
                match registered {
                    Ok(()) => cx.emit(EditorEvent::Saved),
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl ProfileEditor {
    #[cfg(test)]
    pub fn name_input(&self) -> &Entity<InputState> {
        &self.name
    }
}

impl Render for ProfileEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let name = self.name.read(cx).value();
        let mut preview = Avatar::new().name(if name.trim().is_empty() {
            tr!("You")
        } else {
            name.clone()
        });
        if let Some(source) = self
            .avatar
            .as_ref()
            .and_then(|a| cache.picture(&a.ticket, Fit::Avatar))
        {
            preview = preview.src(source);
        }
        let label = |text: SharedString| {
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        let avatar = h_flex()
            .gap_3()
            .items_center()
            .child(preview.scaled(Size::Large))
            .child(
                Button::new("avatar-pick")
                    .label(if self.uploading {
                        tr!("Uploading...")
                    } else if self.avatar.is_some() {
                        tr!("Change")
                    } else {
                        tr!("Upload")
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
                        .child(tr!("Remove"))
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
                                .child(crate::translate::text(title)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(crate::translate::text(hint)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.visibility = visibility;
                            cx.notify();
                        }))
                }));
        let server = self.setup.as_ref().map(|setup| {
            let register = setup.register(self.visibility);
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    v_flex()
                        .flex_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr!("List me on {host}", host = setup.host())),
                        )
                        .child(
                            div()
                                .id("server-hint")
                                .test_support()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(tr!(
                                    "{hint} You can change this later on the Servers page.",
                                    hint = setup.hint(self.visibility)
                                )),
                        ),
                )
                .child(
                    Switch::new("register-server")
                        .checked(register)
                        .disabled(self.visibility == Visibility::Private || self.saving)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(setup) = this.setup.as_mut() {
                                setup.choice = Some(*checked);
                            }
                            cx.notify();
                        })),
                )
        });
        let busy = self.saving || self.uploading;
        let buttons = match &self.setup {
            None => h_flex()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("profile-cancel")
                        .label(tr!("Cancel"))
                        .ghost()
                        .small()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Cancelled))),
                )
                .child(
                    Button::new("profile-save")
                        .label(if self.saving {
                            tr!("Saving...")
                        } else {
                            tr!("Save")
                        })
                        .primary()
                        .small()
                        .disabled(busy || !self.dirty(cx))
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
            Some(setup) => h_flex()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("setup-back")
                        .label(tr!("Back"))
                        .outline()
                        .disabled(busy)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Cancelled))),
                )
                .child(
                    Button::new("get-started")
                        .label(if setup.registering {
                            tr!("Registering with {host}...", host = setup.host())
                        } else if self.saving {
                            tr!("Saving...")
                        } else {
                            tr!("Get Started")
                        })
                        .primary()
                        .disabled(busy || name.trim().is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
        };
        v_flex()
            .gap_3()
            .max_w(rems(35.))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child(if self.setup.is_some() {
                        tr!("Create Your Profile")
                    } else {
                        tr!("Edit profile")
                    }),
            )
            .child(label(tr!("Avatar")))
            .child(avatar)
            .child(label(tr!("Display name")))
            .child(Input::new(&self.name))
            .child(label(tr!("Bio")))
            .child(Textarea::new(&self.bio))
            .child(label(tr!("Visibility")))
            .child(visibility)
            .children(server)
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("profile-error")
                        .test_support()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .child(buttons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ProfileView;
    use crate::test_node::{TestNode, png_file, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size};

    #[gpui_kit::test]
    fn the_form_opens_on_the_stored_profile_and_back_closes_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        node.set_profile("Tess");
        let pubkey = node.pubkey();
        let cache = cx.new(Cache::new);
        let opening = cx.update(|cx| {
            let pubkey = pubkey.clone();
            let cache = cache.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|cx| ProfileView::new(pubkey, cache, cx))
            })
        });
        let (any, view) = crate::opened(opening, cx);
        // Edit before the cache has the profile: the form reads it from the node.
        cache.update(cx, |cache, _| cache.forget_profile(&pubkey));
        cx.update_window(any, |_, window, cx| {
            view.update(cx, |v, cx| v.edit(window, cx))
        })
        .expect("profile window");
        wait_until(cx, |cx| view.read_with(cx, |v, _| v.editor().is_some()));
        let editor = view.read_with(cx, |v, _| v.editor()).unwrap();
        let name = |cx: &mut TestAppContext| {
            editor.read_with(cx, |e, cx| e.name.read(cx).value().to_string())
        };
        assert_eq!(name(cx), "Tess");

        // Back without changes closes the form; with changes it asks first.
        cx.update_window(any, |_, window, cx| {
            editor.update(cx, |e, cx| {
                e.name
                    .update(cx, |n, cx| n.set_value("Tess Two", window, cx))
            })
        })
        .expect("profile window");
        let escape = |cx: &mut TestAppContext| {
            cx.update_window(any, |_, window, cx| {
                view.update(cx, |v, cx| v.escape(window, cx))
            })
            .expect("profile window")
        };
        assert!(escape(cx));
        cx.run_until_parked();
        cx.simulate_prompt_answer("Keep editing");
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.editor().is_some()));
        assert!(escape(cx));
        cx.run_until_parked();
        cx.simulate_prompt_answer("Discard");
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.editor().is_none()));
        assert!(!escape(cx));
    }

    #[gpui_kit::test]
    fn the_own_profile_is_edited_and_saved(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        node.set_profile("Tess");
        let pubkey = node.pubkey();
        let cache = cx.new(Cache::new);
        let opening = cx.update(|cx| {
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
        });
        let (any, view) = crate::opened(opening, cx);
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
        cx.run_until_parked();
        // A picked path on the desktop is the user's own file.
        assert!(path.exists());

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

    #[test]
    fn a_large_avatar_is_fitted_and_a_small_one_kept() {
        let encode = |picture: image::DynamicImage, format| {
            let mut bytes = Vec::new();
            picture
                .write_to(&mut std::io::Cursor::new(&mut bytes), format)
                .unwrap();
            bytes
        };
        let opaque = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2000,
            1000,
            image::Rgb([200, 20, 20]),
        ));
        let (fitted, extension) =
            fit_avatar(&encode(opaque, image::ImageFormat::Png)).expect("fitted");
        assert_eq!(extension, "jpg");
        let fitted = image::load_from_memory(&fitted).unwrap();
        assert_eq!((fitted.width(), fitted.height()), (512, 256));

        // Transparency stays.
        let clear = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1024,
            1024,
            image::Rgba([0, 0, 0, 0]),
        ));
        let (_, extension) = fit_avatar(&encode(clear, image::ImageFormat::Png)).unwrap();
        assert_eq!(extension, "png");

        // A small picture is added as it is, and so is what is not a picture.
        let small = image::DynamicImage::ImageRgb8(image::RgbImage::new(64, 64));
        assert!(fit_avatar(&encode(small, image::ImageFormat::Png)).is_none());
        assert!(fit_avatar(b"not a picture").is_none());
    }
}
