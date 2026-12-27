//! The Preferences page: the identity, the discovery servers, the audio devices, the
//! accent color, the interface size, the privacy settings, how long downloaded media is
//! kept, the recovery phrase, running in the background where that is a choice (Android),
//! checking for updates where the app does that (desktops), quitting and deleting all data.
//!
//! This file holds the page, its state and what the sections share. The state, the
//! actions, the drawing and the tests of each section are in a file of `preferences/`.

use crate::accent;
use crate::app::open_devices;
use crate::bridge::Node;
use crate::legal::{Document, open_document};
use crate::recovery::Verification;
use crate::translate::tr;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyWindowHandle, App, ClipboardItem, Context, Entity, FontWeight, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Task, TestSupportExt, Window, div, prelude::*,
};
use node::api;
use node::error::CmdResult;
use node::types::ServerEntry;
use protocol::Pubkey;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

mod accounts;
mod appearance;
mod application;
mod audio;
mod identity;
mod privacy;
mod security;
mod storage;

use application::KeptRunning;
use audio::Audio;
pub use privacy::Privacy;
use storage::MediaStorage;

pub struct PreferencesView {
    node_id: Option<Pubkey>,
    servers: Vec<ServerEntry>,
    privacy: HashMap<Privacy, bool>,
    privacy_loaded: bool,
    saving: HashSet<Privacy>,
    privacy_error: Option<SharedString>,
    accent: &'static str,
    audio: Audio,
    /// The window of the page, whose dropdowns change after an asynchronous listing.
    window: AnyWindowHandle,
    /// Whether the recovery phrase was verified; `None` until read.
    backed_up: Option<bool>,
    loading_phrase: bool,
    phrase_error: Option<SharedString>,
    /// The check of the phrase shown in a dialog.
    verification: Option<(Entity<Verification>, Subscription)>,
    /// The dialog of the recovery phrase is open.
    phrase_shown: bool,
    wipe_status: Option<SharedString>,
    wiping: bool,
    /// Why adding, switching to or removing an account failed.
    account_error: Option<SharedString>,
    /// An account's data is being deleted.
    removing_account: bool,
    media: MediaStorage,
    background: KeptRunning,
    /// The value last copied, shown as "Copied" for a moment.
    copied: Option<&'static str>,
    _copied_reset: Option<Task<()>>,
}

impl PreferencesView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        if let Some(updates) = crate::updates::shared(cx) {
            cx.observe(&updates, |_, _, cx| cx.notify()).detach();
        }
        Self {
            node_id: None,
            servers: Vec::new(),
            privacy: Privacy::initial_values(),
            privacy_loaded: false,
            saving: HashSet::new(),
            privacy_error: None,
            accent: accent::DEFAULT_ACCENT,
            audio: Audio::new(window, cx),
            window: window.window_handle(),
            backed_up: None,
            loading_phrase: false,
            phrase_error: None,
            verification: None,
            phrase_shown: false,
            wipe_status: None,
            wiping: false,
            account_error: None,
            removing_account: false,
            media: MediaStorage::default(),
            background: KeptRunning::default(),
            copied: None,
            _copied_reset: None,
        }
    }

    /// Read every setting again, each time the page opens.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move {
            let node_id = api::get_node_id(&state).await?;
            let servers = api::list_servers(&state).await?;
            let accent = api::get_accent_color(&state).await?;
            Ok((node_id, servers, accent))
        });
        cx.spawn(async move |this, cx| {
            let result: CmdResult<_> = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((node_id, servers, accent)) => {
                        this.node_id = Some(node_id);
                        this.servers = servers;
                        this.accent = accent::accent(accent.as_deref().unwrap_or("")).name;
                    }
                    Err(e) => log::warn!("loading preferences: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
        self.load_audio(cx);
        self.load_security(cx);
        self.load_media(cx);
        self.load_background(cx);
        if let Some(updates) = crate::updates::shared(cx) {
            updates.update(cx, |updates, cx| updates.load(cx));
        }
        self.load_privacy(cx);
    }

    fn copy(&mut self, key: &'static str, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(key);
        self._copied_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn section(title: &str, cx: &App) -> gpui_kit::Div {
        let theme = cx.theme();
        v_flex()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
    }
}

impl Render for PreferencesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let accounts = self.accounts(cx);
        let mut sections = vec![
            self.identity(cx),
            self.servers(cx),
            Self::section(&tr!("Devices"), cx)
                .child(div().text_sm().text_color(muted).child(tr!(
                    "Link multiple devices to share your identity, follows, and messages."
                )))
                .child(
                    Button::new("manage-devices")
                        .label(tr!("Manage devices"))
                        .small()
                        .outline()
                        .on_click(|_, _, cx| open_devices(cx)),
                )
                .into_any_element(),
            self.audio(cx),
            self.accents(cx),
            self.interface_size(cx),
            self.privacy(cx),
            self.storage(cx),
            self.security(cx),
            self.application(cx),
            Self::section(&tr!("Terms and Privacy"), cx)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("show-terms")
                                .label(tr!("Terms of Use"))
                                .small()
                                .outline()
                                .on_click(|_, window, cx| {
                                    open_document(Document::Terms, window, cx)
                                }),
                        )
                        .child(
                            Button::new("show-privacy")
                                .label(tr!("Privacy Policy"))
                                .small()
                                .outline()
                                .on_click(|_, window, cx| {
                                    open_document(Document::Privacy, window, cx)
                                }),
                        ),
                )
                .into_any_element(),
            self.danger_zone(cx),
        ];
        if let Some(accounts) = accounts {
            sections.insert(1, accounts);
        }
        let theme = cx.theme();
        v_flex()
            .size_full()
            .child(
                div()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Preferences")),
            )
            .child(
                div()
                    .id("preferences-page")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(v_flex().gap_4().p_4().children(sections)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::test_node::{TestNode, wait_until};
    use crate::test_server::discovery;
    use gpui_kit::TestAppContext;
    use gpui_kit::component::theme::Theme;

    /// The theme's primary color, after checking that primary buttons are drawn in it
    /// with white text.
    fn primary(cx: &mut TestAppContext) -> gpui_kit::Hsla {
        cx.update(|cx| {
            let theme = Theme::global(cx);
            assert_eq!(theme.tokens.button_primary.color, theme.primary);
            assert_eq!(theme.button_primary_foreground, gpui_kit::white());
            theme.primary
        })
    }

    #[gpui_kit::test]
    fn settings_are_shown_and_changed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let server = discovery("Commons", Vec::new(), Vec::new());
        let url = server.url().to_string();
        node.run(move |state| async move { api::add_server(&state, url).await });
        let post = node
            .run(|state| async move { api::create_post(&state, api::NewPost::text("Kept")).await });
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        // The default accent colors the theme from the start.
        wait_until(cx, |cx| primary(cx) == accent::accent("red").color());

        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.node_id.is_some() && view.privacy_loaded)
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.node_id.clone()),
            Some(node.node_id())
        );
        click(window, "copy-pubkey", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(node.pubkey().to_string()));
        assert!(shows(window, "audio-input", cx));

        assert!(view.read_with(cx, |view, _| view.privacy_value(Privacy::ShareFollows)));
        reveal(window, "preferences-page", "privacy-share-follows", cx);
        click(window, "privacy-share-follows", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| !view.privacy_value(Privacy::ShareFollows))
        });
        assert!(!node.run(|state| async move { api::get_share_follows(&state).await }));

        assert!(view.read_with(cx, |view, _| view.privacy_value(Privacy::StageRelay)));
        reveal(window, "preferences-page", "privacy-stage-relay", cx);
        click(window, "privacy-stage-relay", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| !view.privacy_value(Privacy::StageRelay))
        });
        assert!(!node.run(|state| async move { api::get_stage_relay(&state).await }));

        // Deleted posts are not kept unless the user turns that on.
        assert!(!view.read_with(cx, |view, _| view.privacy_value(Privacy::KeepDeletedPosts)));
        reveal(window, "preferences-page", "privacy-keep-deleted-posts", cx);
        click(window, "privacy-keep-deleted-posts", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.privacy_value(Privacy::KeepDeletedPosts))
        });
        assert!(node.run(|state| async move { api::get_keep_deleted_posts(&state).await }));

        reveal(window, "preferences-page", "accent-blue", cx);
        click(window, "accent-blue", cx);
        assert_eq!(primary(cx), accent::accent("blue").color());
        wait_until(cx, |_| {
            node.run(|state| async move { api::get_accent_color(&state).await })
                == Some("blue".into())
        });

        // Deleting all data asks the node's question first; declined, nothing changes.
        reveal(window, "preferences-page", "wipe-data", cx);
        click(window, "wipe-data", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        wait_until(cx, |cx| view.read_with(cx, |view, _| !view.wiping));
        assert!(view.read_with(cx, |view, _| view.wipe_status.is_none()));
        let id = post.id.clone();
        assert!(
            node.run(move |state| async move { api::get_post(&state, id).await })
                .is_some()
        );

        reveal(window, "preferences-page", "show-privacy", cx);
        click(window, "show-privacy", cx);
        wait_until(cx, |cx| shows(window, "legal-document", cx));
        click(window, "legal-close", cx);
        wait_until(cx, |cx| !shows(window, "legal-document", cx));

        reveal(window, "preferences-page", "manage-servers", cx);
        click(window, "manage-servers", cx);
        wait_until(cx, |cx| shows(window, "server-open-0", cx));
    }
}
