//! The welcome page, shown instead of the app while the user has no profile: it
//! introduces the identity, shows the recovery phrase and checks that it was written
//! down, recovers another identity from its phrase, and sets up the profile.

use crate::accounts::{self, Accounts};
use crate::bridge::Node;
use crate::cache::Cache;
use crate::profile_editor::{EditorEvent, ProfileEditor};
use crate::recovery::{Verification, VerificationEvent, word_grid};
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Disableable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, EventEmitter, FontWeight, Global,
    IntoElement, ParentElement, PromptLevel, Render, SharedString, Styled, Subscription, Task,
    TestSupportExt, Window, div, prelude::*, rems,
};
use node::api;
use protocol::Pubkey;
use std::time::Duration;

/// The discovery server the profile setup offers by default.
pub const DEFAULT_DISCOVERY_SERVER: &str = "https://discovery.identia.app";

/// The discovery server the profile setup offers in place of the default one.
pub struct OfferedServer(pub String);

impl Global for OfferedServer {}

/// The user created a profile; the app is shown.
pub struct Finished;

enum Step {
    Intro,
    Recovery,
    /// The phrase, held only while this step is shown.
    Phrase {
        words: Vec<String>,
        revealed: bool,
    },
    Verification {
        view: Entity<Verification>,
        _subscription: Subscription,
    },
    Profile {
        editor: Entity<ProfileEditor>,
        _subscription: Subscription,
    },
}

pub struct WelcomeView {
    cache: Entity<Cache>,
    step: Step,
    node_id: Option<Pubkey>,
    /// Another device removed this one, so its data and its identity were deleted.
    removed: bool,
    error: Option<SharedString>,
    loading_phrase: bool,
    copied: Option<&'static str>,
    _copied_reset: Option<Task<()>>,
    phrase_input: Entity<TextareaState>,
    recovering: bool,
    recovery_error: Option<SharedString>,
    _subscription: Subscription,
}

impl EventEmitter<Finished> for WelcomeView {}

impl WelcomeView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let phrase_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 6)
                .placeholder(tr!("Enter your 24 words separated by spaces"))
        });
        let subscription = cx.subscribe(&phrase_input, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        let start = Node::global(cx).call(|state| async move {
            let removed = api::take_device_removed_notice(&state)
                .await
                .unwrap_or_else(|e| {
                    log::warn!("reading the device removal notice: {e}");
                    false
                });
            Ok((
                api::get_node_id(&state).await?,
                removed,
                api::is_seed_phrase_backed_up(&state).await?,
            ))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = start.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((node_id, removed, backed_up)) => {
                        this.node_id = Some(node_id);
                        this.removed = removed;
                        if backed_up {
                            this.show_profile(window, cx);
                        }
                    }
                    Err(e) => this.error = Some(tr!("Starting failed: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            cache,
            step: Step::Intro,
            node_id: None,
            removed: false,
            error: None,
            loading_phrase: false,
            copied: None,
            _copied_reset: None,
            phrase_input,
            recovering: false,
            recovery_error: None,
            _subscription: subscription,
        }
    }

    /// Escape (Back): one step back, to the intro, or from the check of the phrase to the
    /// phrase. Returns false on the intro, where Back leaves the app.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.step {
            Step::Intro => false,
            Step::Verification { .. } => {
                self.show_phrase(window, cx);
                true
            }
            Step::Recovery | Step::Phrase { .. } => {
                self.go(Step::Intro, cx);
                true
            }
            Step::Profile { .. } => {
                self.leave_profile(window, cx);
                true
            }
        }
    }

    /// From the profile setup back to the intro, once the user agrees to discard what
    /// they entered. Not while the profile saves: the node would save and register it,
    /// but the setup would never finish, leaving the user on the intro with a blank form.
    fn leave_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Step::Profile { editor, .. } = &self.step else {
            return;
        };
        let editor = editor.read(cx);
        if editor.busy() {
            return;
        }
        if !editor.dirty(cx) {
            self.go(Step::Intro, cx);
            return;
        }
        let (discard, keep) = (tr!("Discard"), tr!("Keep editing"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Discard the changes to your profile?"),
            None,
            &[discard.as_ref(), keep.as_ref()],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    if matches!(this.step, Step::Profile { .. }) {
                        this.go(Step::Intro, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// Show `step`. No step entered through here holds the phrase.
    fn go(&mut self, step: Step, cx: &mut Context<Self>) {
        self.error = None;
        self.step = step;
        cx.notify();
    }

    /// From the intro: the profile setup if the phrase is backed up, else the phrase.
    fn continue_from_intro(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let backed_up = Node::global(cx)
            .call(|state| async move { api::is_seed_phrase_backed_up(&state).await });
        cx.spawn_in(window, async move |this, cx| {
            let backed_up = backed_up.await.unwrap_or(false);
            let _ = this.update_in(cx, |this, window, cx| {
                if backed_up {
                    this.show_profile(window, cx);
                } else {
                    this.show_phrase(window, cx);
                }
            });
        })
        .detach();
    }

    /// Load the phrase and show it. The step is kept if loading fails.
    fn show_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading_phrase {
            return;
        }
        self.loading_phrase = true;
        self.error = None;
        let phrase =
            Node::global(cx).call(|state| async move { api::get_seed_phrase(&state).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = phrase.await;
            let _ = this.update(cx, |this, cx| {
                this.loading_phrase = false;
                match result {
                    Ok(phrase) => {
                        let words = phrase.split(' ').map(str::to_string).collect();
                        this.step = Step::Phrase {
                            words,
                            revealed: false,
                        };
                    }
                    Err(e) if e.to_string() == "cancelled" => {}
                    Err(e) => {
                        this.error = Some(tr!(
                            "Could not load the recovery phrase: {error}",
                            error = e
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn show_verification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let verification = cx.new(|cx| Verification::new(window, cx));
        let subscription = cx.subscribe_in(
            &verification,
            window,
            |this, _, event: &VerificationEvent, window, cx| match event {
                VerificationEvent::Back => this.show_phrase(window, cx),
                VerificationEvent::Verified => this.show_profile(window, cx),
            },
        );
        self.go(
            Step::Verification {
                view: verification,
                _subscription: subscription,
            },
            cx,
        );
    }

    fn show_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server = cx
            .try_global::<OfferedServer>()
            .map_or(DEFAULT_DISCOVERY_SERVER.to_string(), |server| {
                server.0.clone()
            });
        let (pubkey, cache) = (Node::global(cx).pubkey().clone(), self.cache.clone());
        let editor = cx.new(|cx| ProfileEditor::setup(pubkey, cache, server, window, cx));
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &EditorEvent, window, cx| match event {
                EditorEvent::Saved => cx.emit(Finished),
                EditorEvent::Cancelled => this.leave_profile(window, cx),
            },
        );
        self.go(
            Step::Profile {
                editor,
                _subscription: subscription,
            },
            cx,
        );
    }

    /// Replace the identity with the one of the phrase typed, once the user confirms the
    /// node's question; the app then starts again.
    fn recover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recovering {
            return;
        }
        let text = self.phrase_input.read(cx).value().to_lowercase();
        let words: Vec<&str> = text.split_whitespace().collect();
        if words.len() != 24 {
            self.recovery_error = Some(tr!("Recovery phrase must be exactly 24 words."));
            cx.notify();
            return;
        }
        let phrase = words.join(" ");
        self.recovering = true;
        self.recovery_error = None;
        let recover = Node::global(cx)
            .call(|state| async move { api::recover_from_seed_phrase(&state, phrase).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = recover.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        this.phrase_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        // Every view holds the replaced identity.
                        cx.restart();
                    }
                    Err(e) => {
                        this.recovering = false;
                        if e.to_string() != "cancelled" {
                            this.recovery_error = Some(tr!("Recovery failed: {error}", error = e));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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

    fn heading(text: &str) -> impl IntoElement {
        div()
            .text_2xl()
            .font_weight(FontWeight::SEMIBOLD)
            .text_center()
            .child(text.to_string())
    }

    fn description(text: &str, cx: &App) -> impl IntoElement {
        div()
            .text_color(cx.theme().muted_foreground)
            .text_center()
            .child(text.to_string())
    }

    fn intro(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, mono, accent) = (
            theme.muted_foreground,
            theme.mono_font_family.clone(),
            theme.primary,
        );
        let key =
            |key: &'static str, label: SharedString, value: String, cx: &mut Context<Self>| {
                let chars: Vec<char> = value.chars().collect();
                let short: String = if chars.len() > 24 {
                    let head: String = chars[..16].iter().collect();
                    let tail: String = chars[chars.len() - 8..].iter().collect();
                    format!("{head}...{tail}")
                } else {
                    value.clone()
                };
                v_flex()
                    .gap_1()
                    .items_center()
                    .child(div().text_sm().text_color(muted).child(label))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .id(SharedString::from(format!("welcome-{key}")))
                                    .test_support()
                                    .cursor_pointer()
                                    .font_family(mono.clone())
                                    .text_sm()
                                    .child(short)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy(key, value.clone(), cx)
                                    })),
                            )
                            .when(self.copied == Some(key), |row| {
                                row.child(div().text_sm().text_color(accent).child(tr!("Copied!")))
                            }),
                    )
            };
        let pubkey = Node::global(cx).pubkey().to_string();
        v_flex()
            .gap_4()
            .items_center()
            .child(Self::heading(&tr!("Welcome")))
            .child(div().text_lg().text_center().child(tr!(
                "A peer-to-peer social network. No servers, no middlemen."
            )))
            .child(Self::description(
                &tr!(
                    "Your identity is a cryptographic key pair stored on your device. You own \
                     your data."
                ),
                cx,
            ))
            .children(self.node_id.clone().map(|node_id| {
                key(
                    "node-id",
                    tr!("Your Node ID (transport address)"),
                    node_id.to_string(),
                    cx,
                )
            }))
            .child(key(
                "pubkey",
                tr!("Your Public Key (permanent identity)"),
                pubkey,
                cx,
            ))
            .child(
                Button::new("welcome-continue")
                    .label(tr!("Continue"))
                    .primary()
                    .w_full()
                    .disabled(self.loading_phrase)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.continue_from_intro(window, cx)),
                    ),
            )
            .child(
                Button::new("welcome-recover")
                    .label(tr!("Recover existing identity"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.go(Step::Recovery, cx))),
            )
            .children(self.other_accounts(cx))
            .into_any_element()
    }

    /// The way back from an account added by mistake: a button for each other account
    /// on this device, which opens it.
    fn other_accounts(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(accounts) = cx.try_global::<Accounts>() else {
            return Vec::new();
        };
        accounts
            .list()
            .iter()
            .filter(|account| account.id != accounts.active())
            .map(|account| {
                let id = account.id.clone();
                Button::new(SharedString::from(format!("welcome-switch-{id}")))
                    .label(tr!("Switch to {account}", account = account.label()))
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(e) = accounts::switch_to(&id, cx) {
                            this.error =
                                Some(tr!("The account could not be opened: {error}", error = e));
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn phrase(&self, words: &[String], revealed: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let warning = theme.warning;
        let shown = if revealed {
            word_grid(words, cx).into_any_element()
        } else {
            v_flex()
                .gap_3()
                .items_center()
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .child(div().text_sm().text_color(warning).child(tr!(
                    "Make sure no one is looking at your screen before revealing."
                )))
                .child(
                    Button::new("reveal-phrase")
                        .label(tr!("Reveal Recovery Phrase"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Step::Phrase { revealed, .. } = &mut this.step {
                                *revealed = true;
                            }
                            cx.notify();
                        })),
                )
                .into_any_element()
        };
        v_flex()
            .gap_4()
            .child(Self::heading(&tr!("Back Up Your Recovery Phrase")))
            .child(Self::description(
                &tr!(
                    "This 24-word phrase is the only way to recover your identity. Write it \
                     down on paper and store it somewhere safe. If you lose it, your identity \
                     cannot be recovered. Do not copy it to the clipboard, a screenshot or a \
                     file: other applications can read those."
                ),
                cx,
            ))
            .child(shown)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("seed-back")
                            .label(tr!("Back"))
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.go(Step::Intro, cx))),
                    )
                    .when(revealed, |row| {
                        row.child(
                            Button::new("seed-written")
                                .label(tr!("I've Written It Down"))
                                .primary()
                                .flex_1()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_verification(window, cx)
                                })),
                        )
                    }),
            )
            .child(
                Button::new("seed-skip")
                    .label(tr!("Skip for now (not recommended)"))
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.show_profile(window, cx))),
            )
            .into_any_element()
    }

    fn recovery(&self, cx: &mut Context<Self>) -> AnyElement {
        let danger = cx.theme().danger;
        let empty = self.phrase_input.read(cx).value().trim().is_empty();
        v_flex()
            .gap_4()
            .child(Self::heading(&tr!("Recover Your Identity")))
            .child(Self::description(
                &tr!(
                    "Enter your 24-word recovery phrase to restore your identity on this \
                     device. This replaces the identity and deletes all data stored on this \
                     device."
                ),
                cx,
            ))
            .child(Self::description(
                &tr!(
                    "Use recovery when your other devices are lost. The recovered device \
                     announces itself as your only device, so others stop reaching your other \
                     devices. To add a device while you still have one, link it from Linked \
                     Devices instead."
                ),
                cx,
            ))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Recovery Phrase")),
            )
            .child(Textarea::new(&self.phrase_input).disabled(self.recovering))
            .when_some(self.recovery_error.clone(), |step, error| {
                step.child(
                    div()
                        .id("recovery-error")
                        .test_support()
                        .text_sm()
                        .text_color(danger)
                        .child(error),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("recovery-back")
                            .label(tr!("Back"))
                            .outline()
                            .disabled(self.recovering)
                            .on_click(cx.listener(|this, _, _, cx| this.go(Step::Intro, cx))),
                    )
                    .child(
                        Button::new("recover-identity")
                            .label(if self.recovering {
                                tr!("Recovering...")
                            } else {
                                tr!("Recover Identity")
                            })
                            .primary()
                            .flex_1()
                            .disabled(empty || self.recovering)
                            .on_click(cx.listener(|this, _, window, cx| this.recover(window, cx))),
                    ),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub fn verification(&self) -> Option<Entity<Verification>> {
        match &self.step {
            Step::Verification { view, .. } => Some(view.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn editor(&self) -> Option<Entity<ProfileEditor>> {
        match &self.step {
            Step::Profile { editor, .. } => Some(editor.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn phrase_input(&self) -> &Entity<TextareaState> {
        &self.phrase_input
    }
}

impl Render for WelcomeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let protect = matches!(
            self.step,
            Step::Recovery | Step::Phrase { .. } | Step::Verification { .. }
        );
        // Shown only while the app shows the Feed page; elsewhere `AppView` lets go.
        crate::sensitive::hold(crate::sensitive::Holder::Welcome, protect, cx);
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let step = match &self.step {
            Step::Intro => self.intro(cx),
            Step::Recovery => self.recovery(cx),
            Step::Phrase { words, revealed } => {
                let (words, revealed) = (words.clone(), *revealed);
                self.phrase(&words, revealed, cx)
            }
            Step::Verification { view, .. } => v_flex()
                .gap_4()
                .child(Self::heading(&tr!("Verify Your Phrase")))
                .child(view.clone())
                .into_any_element(),
            Step::Profile { editor, .. } => editor.clone().into_any_element(),
        };
        div()
            .id("welcome-page")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .min_h_full()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(rems(28.75))
                            .gap_4()
                            .when(self.removed, |page| {
                                page.child(
                                    div()
                                        .id("removed-notice")
                                        .test_support()
                                        .text_color(muted)
                                        .text_center()
                                        .child(tr!(
                                            "Another device of your identity removed this \
                                             device, so its data and its copy of the identity \
                                             were deleted. Create a new identity, recover one, \
                                             or link this device again."
                                        )),
                                )
                            })
                            .when_some(self.error.clone(), |page, error| {
                                page.child(
                                    div()
                                        .id("welcome-error")
                                        .test_support()
                                        .text_color(danger)
                                        .text_center()
                                        .child(error),
                                )
                            })
                            .child(step),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppView;
    use crate::app::tests::{click, open, shows};
    use crate::recovery::tests::shown_words;
    use crate::test_node::{TestNode, wait_until};
    use crate::test_server::{TestServer, discovery};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, TestAppContext};
    use protocol::Visibility;
    use std::cell::Cell;
    use std::rc::Rc;

    /// Open the app with `node`, offering `server` for the profile, and wait for the
    /// welcome page.
    fn open_welcome(
        cx: &mut TestAppContext,
        node: &mut TestNode,
        server: &TestServer,
    ) -> (AnyWindowHandle, Entity<AppView>, Entity<WelcomeView>) {
        let url = server.url().to_string();
        cx.update(|cx| cx.set_global(OfferedServer(url)));
        let (window, app) = open(cx, node.take_events());
        wait_until(cx, |cx| shows(window, "welcome-continue", cx));
        let welcome = app
            .read_with(cx, |app, _| app.welcome())
            .expect("the welcome page");
        (window, app, welcome)
    }

    fn type_into<S: 'static>(
        window: AnyWindowHandle,
        input: &Entity<S>,
        text: &str,
        cx: &mut TestAppContext,
        set: fn(&mut S, String, &mut Window, &mut Context<S>),
    ) {
        let text = text.to_string();
        cx.update_window(window, |_, window, cx| {
            input.update(cx, |input, cx| set(input, text, window, cx))
        })
        .expect("app window");
        cx.run_until_parked();
    }

    fn disabled(window: AnyWindowHandle, id: &'static str, cx: &mut TestAppContext) -> bool {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find(id).disabled() == Some(true)
        })
        .expect("app window")
    }

    /// Wait for the profile form and name the user `name`.
    fn name_profile(
        window: AnyWindowHandle,
        welcome: &Entity<WelcomeView>,
        name: &str,
        cx: &mut TestAppContext,
    ) {
        wait_until(cx, |cx| shows(window, "get-started", cx));
        assert!(disabled(window, "get-started", cx));
        let editor = welcome
            .read_with(cx, |welcome, _| welcome.editor())
            .expect("the form");
        let input = editor.read_with(cx, |editor, _| editor.name_input().clone());
        type_into(window, &input, name, cx, |input, text, window, cx| {
            input.set_value(text, window, cx)
        });
        assert!(!disabled(window, "get-started", cx));
    }

    #[gpui_kit::test]
    fn a_new_identity_backs_up_its_phrase_and_creates_a_profile(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        // Before the profile exists the node gives the phrase without asking.
        let phrase = node.run(|state| async move { api::get_seed_phrase(&state).await });
        let words: Vec<String> = phrase.split(' ').map(str::to_string).collect();
        let server = discovery("Commons", Vec::new(), Vec::new());
        let (window, app, welcome) = open_welcome(cx, &mut node, &server);
        assert!(shows(window, "nav-preferences", cx));

        click(window, "welcome-pubkey", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(node.pubkey().to_string()));

        // The phrase is hidden until revealed, and leaving the step forgets it.
        click(window, "welcome-continue", cx);
        wait_until(cx, |cx| shows(window, "reveal-phrase", cx));
        assert!(!shows(window, "seed-word-0", cx));
        assert!(!shows(window, "seed-written", cx));
        click(window, "seed-back", cx);
        assert!(shows(window, "welcome-continue", cx));
        click(window, "welcome-continue", cx);
        wait_until(cx, |cx| shows(window, "reveal-phrase", cx));
        click(window, "reveal-phrase", cx);
        assert_eq!(shown_words(window, cx), words);
        // The phrase is protected while it is on screen, and not on another page.
        assert!(cx.update(|cx| crate::sensitive::protected(cx)));
        click(window, "nav-preferences", cx);
        assert!(!cx.update(|cx| crate::sensitive::protected(cx)));
        click(window, "nav-feed", cx);
        assert!(cx.update(|cx| crate::sensitive::protected(cx)));

        click(window, "seed-written", cx);
        assert!(!shows(window, "seed-word-0", cx));
        let verification = welcome
            .read_with(cx, |welcome, _| welcome.verification())
            .expect("the check");
        let (positions, inputs) = verification.read_with(cx, |verification, _| {
            (
                verification.positions().to_vec(),
                verification.inputs().to_vec(),
            )
        });
        for (position, input) in positions.iter().zip(&inputs) {
            type_into(
                window,
                input,
                &words[*position],
                cx,
                |input, text, window, cx| input.set_value(text, window, cx),
            );
        }
        click(window, "verify-submit", cx);
        name_profile(window, &welcome, "Tess", cx);
        click(window, "visibility-listed", cx);
        assert!(shows(window, "server-hint", cx));
        click(window, "get-started", cx);
        wait_until(cx, |cx| app.read_with(cx, |app, _| app.welcome().is_none()));
        assert!(!shows(window, "welcome-page", cx));

        let profile = node
            .run(|state| async move { api::get_my_profile(&state).await })
            .expect("a profile");
        assert_eq!(
            (profile.display_name.as_str(), profile.visibility),
            ("Tess", Visibility::Listed)
        );
        assert!(node.run(|state| async move { api::is_seed_phrase_backed_up(&state).await }));
        let servers = node.run(|state| async move { api::list_servers(&state).await });
        assert_eq!(servers.len(), 1);
        assert!(servers[0].registered_at.is_some());
        assert!(
            server
                .requests()
                .iter()
                .any(|request| request.contains("/api/v1/register"))
        );
    }

    #[gpui_kit::test]
    fn a_skipped_backup_and_a_private_profile_register_nowhere(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let server = discovery("Commons", Vec::new(), Vec::new());
        let (window, app, welcome) = open_welcome(cx, &mut node, &server);
        click(window, "welcome-continue", cx);
        wait_until(cx, |cx| shows(window, "seed-skip", cx));
        click(window, "seed-skip", cx);
        wait_until(cx, |cx| shows(window, "setup-back", cx));
        click(window, "setup-back", cx);
        assert!(shows(window, "welcome-continue", cx));
        click(window, "welcome-continue", cx);
        wait_until(cx, |cx| shows(window, "seed-skip", cx));
        click(window, "seed-skip", cx);

        name_profile(window, &welcome, "Tess", cx);
        // Back asks before throwing away what was entered.
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Keep editing");
        cx.run_until_parked();
        assert!(shows(window, "get-started", cx));
        assert!(!disabled(window, "register-server", cx));
        click(window, "visibility-private", cx);
        assert!(disabled(window, "register-server", cx));
        click(window, "get-started", cx);
        wait_until(cx, |cx| app.read_with(cx, |app, _| app.welcome().is_none()));

        assert!(server.requests().is_empty());
        assert!(
            node.run(|state| async move { api::list_servers(&state).await })
                .is_empty()
        );
        assert!(!node.run(|state| async move { api::is_seed_phrase_backed_up(&state).await }));
    }

    #[gpui_kit::test]
    fn a_backed_up_phrase_leads_straight_to_the_profile(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.run(|state| async move { api::mark_seed_phrase_backed_up(&state).await });
        let server = discovery("Commons", Vec::new(), Vec::new());
        let url = server.url().to_string();
        cx.update(|cx| cx.set_global(OfferedServer(url)));
        let (window, _) = open(cx, node.take_events());
        wait_until(cx, |cx| shows(window, "get-started", cx));
        click(window, "setup-back", cx);
        click(window, "welcome-continue", cx);
        wait_until(cx, |cx| shows(window, "get-started", cx));
        assert!(!shows(window, "reveal-phrase", cx));
    }

    #[gpui_kit::test]
    fn another_account_is_opened_from_the_welcome_page(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let server = discovery("Commons", Vec::new(), Vec::new());
        let dir = tempfile::tempdir().expect("temporary directory");
        let root = dir.path().to_path_buf();
        // A named first account, and a new one in use.
        let mut accounts = Accounts::load(root.clone());
        accounts.describe(Some("Tess"), "aa11");
        accounts.add().expect("a second account");
        cx.update(|cx| cx.set_global(accounts));
        let restarted = Rc::new(Cell::new(false));
        let _restart = cx.update(|cx| {
            let restarted = restarted.clone();
            cx.on_app_restart(move |_| restarted.set(true))
        });
        let (window, _, _) = open_welcome(cx, &mut node, &server);

        assert!(!shows(window, "welcome-switch-2", cx));
        click(window, "welcome-switch-main", cx);
        assert!(restarted.get());
        assert_eq!(Accounts::load(root.clone()).active(), "main");
        assert_eq!(Accounts::load(root.clone()).active_dir(), root);
    }

    #[gpui_kit::test]
    fn an_identity_is_recovered_from_its_phrase(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let mut peer = TestNode::start_peer();
        peer.set_profile("Bea");
        peer.accept_questions();
        let phrase = peer.run(|state| async move { api::get_seed_phrase(&state).await });
        let server = discovery("Commons", Vec::new(), Vec::new());
        let restarted = Rc::new(Cell::new(false));
        let _restart = cx.update(|cx| {
            let restarted = restarted.clone();
            cx.on_app_restart(move |_| restarted.set(true))
        });
        let (window, _, welcome) = open_welcome(cx, &mut node, &server);

        click(window, "welcome-recover", cx);
        wait_until(cx, |cx| shows(window, "recover-identity", cx));
        assert!(disabled(window, "recover-identity", cx));
        let input = welcome.read_with(cx, |welcome, _| welcome.phrase_input().clone());
        let set =
            |input: &mut TextareaState,
             text: String,
             window: &mut Window,
             cx: &mut Context<TextareaState>| { input.set_value(text, window, cx) };
        type_into(window, &input, "one two three", cx, set);
        click(window, "recover-identity", cx);
        assert!(shows(window, "recovery-error", cx));

        // Case and spacing do not matter.
        let typed = format!("  {}\n", phrase.to_uppercase().replace(' ', "  "));
        type_into(window, &input, &typed, cx, set);
        click(window, "recover-identity", cx);
        assert!(!shows(window, "recovery-error", cx));
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        wait_until(cx, |cx| {
            welcome.read_with(cx, |welcome, _| !welcome.recovering)
        });
        assert!(!shows(window, "recovery-error", cx));
        assert!(!restarted.get());

        click(window, "recover-identity", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Replace identity");
        wait_until(cx, |_| restarted.get());
        let pubkey = node.run(|state| async move { api::get_pubkey(&state).await });
        assert_eq!(pubkey, peer.pubkey());
    }
}
