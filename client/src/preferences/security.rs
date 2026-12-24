//! The Security section of the Preferences page: showing the recovery phrase and
//! checking that it was written down.

use super::PreferencesView;
use crate::bridge::Node;
use crate::recovery::{Verification, VerificationEvent, word_grid};
use crate::translate::tr;
use gpui_kit::component::WindowExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, FontWeight, IntoElement, ParentElement, Styled,
    TestSupportExt, Window, div, prelude::*, rems,
};
use node::api;
use std::rc::Rc;

impl PreferencesView {
    /// Read whether the recovery phrase was verified.
    pub(super) fn load_security(&mut self, cx: &mut Context<Self>) {
        let backed_up = Node::global(cx)
            .call(|state| async move { api::is_seed_phrase_backed_up(&state).await });
        cx.spawn(async move |this, cx| {
            let result = backed_up.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(backed_up) => this.backed_up = Some(backed_up),
                    Err(e) => log::warn!("reading the recovery phrase backup state: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl PreferencesView {
    /// Show the recovery phrase once the user confirms the node's question.
    fn show_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading_phrase {
            return;
        }
        self.loading_phrase = true;
        self.phrase_error = None;
        let phrase =
            Node::global(cx).call(|state| async move { api::get_seed_phrase(&state).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = phrase.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_phrase = false;
                match result {
                    Ok(phrase) => {
                        let words = phrase.split(' ').map(str::to_string).collect();
                        this.open_phrase(words, window, cx);
                    }
                    Err(e) if e.to_string() == "cancelled" => {}
                    Err(e) => this.phrase_error = Some(tr!("Error: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The dialog showing `words`, held only while it is open; it offers to verify the
    /// backup if that was not done.
    fn open_phrase(&mut self, words: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let words = Rc::new(words);
        let offer_verification = self.backed_up == Some(false);
        self.phrase_shown = true;
        self.protect(cx);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, cx| {
            let view = view.clone();
            let closed = view.clone();
            dialog
                .title(tr!("Recovery phrase"))
                .w(rems(28.75).to_pixels(window.rem_size()))
                .child(
                    v_flex()
                        .gap_3()
                        .child(div().text_sm().child(tr!(
                            "Write these 24 words down in order. Do not copy them to the \
                             clipboard, a screenshot or a file."
                        )))
                        .child(word_grid(&words, cx)),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("phrase-close")
                                .label(tr!("Close"))
                                .outline()
                                .on_click({
                                    let view = view.clone();
                                    move |_, window, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            this.phrase_shown = false;
                                            this.protect(cx);
                                        });
                                        window.close_dialog(cx);
                                    }
                                }),
                        )
                        .when(offer_verification, |footer| {
                            footer.child(
                                Button::new("verify-backup")
                                    .label(tr!("Verify backup"))
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            this.start_verification(window, cx)
                                        });
                                    }),
                            )
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = closed.update(cx, |this, cx| {
                        this.phrase_shown = false;
                        this.protect(cx);
                    });
                })
        });
    }

    /// Protect the screen while the phrase or its check is shown, and only then
    /// (`sensitive`). The dialogs close in either order, so this follows both.
    fn protect(&mut self, cx: &mut Context<Self>) {
        let on = self.phrase_shown || self.verification.is_some();
        if on != self.protected {
            self.protected = on;
            crate::sensitive::set(on, cx);
        }
    }

    /// Replace the phrase's dialog with the check of three of its words.
    fn start_verification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        self.phrase_shown = false;
        let verification = cx.new(|cx| Verification::new(window, cx));
        let subscription = cx.subscribe_in(
            &verification,
            window,
            |this, _, event: &VerificationEvent, window, cx| {
                if let VerificationEvent::Verified = event {
                    this.backed_up = Some(true);
                }
                this.verification = None;
                this.protect(cx);
                window.close_dialog(cx);
                cx.notify();
            },
        );
        self.verification = Some((verification.clone(), subscription));
        self.protect(cx);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, _| {
            let view = view.clone();
            dialog
                .title(tr!("Verify recovery phrase"))
                .w(rems(28.75).to_pixels(window.rem_size()))
                .child(verification.clone())
                .on_close(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.verification = None;
                        this.protect(cx);
                    });
                })
        });
    }

    pub(super) fn security(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning, danger) = (theme.muted_foreground, theme.warning, theme.danger);
        let description = if self.backed_up == Some(false) {
            div()
                .id("backup-reminder")
                .test_support()
                .text_sm()
                .text_color(warning)
                .child(tr!(
                    "The recovery phrase is not backed up. If this device is lost or its data \
                     is deleted, the identity cannot be recovered. Show the phrase, write it \
                     down, then verify it."
                ))
        } else {
            div()
                .id("phrase-description")
                .test_support()
                .text_sm()
                .text_color(muted)
                .child(tr!(
                    "The 24-word recovery phrase restores this identity on another device. \
                 Anyone who reads it controls the identity."
                ))
        };
        Self::section(&tr!("Security"), cx)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Recovery phrase")),
            )
            .child(description)
            .when_some(self.phrase_error.clone(), |section, error| {
                section.child(div().text_sm().text_color(danger).child(error))
            })
            .child(
                Button::new("show-phrase")
                    .label(if self.loading_phrase {
                        tr!("Waiting for confirmation...")
                    } else {
                        tr!("Show recovery phrase")
                    })
                    .small()
                    .outline()
                    .disabled(self.loading_phrase)
                    .on_click(cx.listener(|this, _, window, cx| this.show_phrase(window, cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::recovery::tests::shown_words;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    #[gpui_kit::test]
    fn the_recovery_phrase_is_shown_and_verified(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        // Before the profile exists the node gives the phrase without asking.
        let phrase = node.run(|state| async move { api::get_seed_phrase(&state).await });
        let words: Vec<String> = phrase.split(' ').map(str::to_string).collect();
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.backed_up == Some(false))
        });
        reveal(window, "preferences-page", "show-phrase", cx);
        assert!(shows(window, "backup-reminder", cx));

        // Declining the node's question shows nothing.
        click(window, "show-phrase", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        wait_until(cx, |cx| view.read_with(cx, |view, _| !view.loading_phrase));
        assert!(!shows(window, "seed-word-0", cx));
        assert!(view.read_with(cx, |view, _| view.phrase_error.is_none()));

        click(window, "show-phrase", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Show phrase");
        wait_until(cx, |cx| shows(window, "seed-word-23", cx));
        assert_eq!(shown_words(window, cx), words);

        click(window, "verify-backup", cx);
        wait_until(cx, |cx| shows(window, "verify-submit", cx));
        assert!(!shows(window, "seed-word-0", cx));
        let verification = view.read_with(cx, |view, _| {
            view.verification
                .as_ref()
                .map(|(verification, _)| verification.clone())
                .expect("the check is open")
        });
        let (positions, inputs) = verification.read_with(cx, |verification, _| {
            (
                verification.positions().to_vec(),
                verification.inputs().to_vec(),
            )
        });
        assert_eq!(positions.len(), 3);
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        let fill = |answers: Vec<String>, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                for (input, answer) in inputs.iter().zip(answers) {
                    input.update(cx, |input, cx| input.set_value(answer, window, cx));
                }
            })
            .expect("app window");
            cx.run_until_parked();
        };
        let disabled = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("verify-submit").disabled() == Some(true)
            })
            .expect("app window")
        };
        assert!(disabled(cx));

        // A wrong word is refused and the phrase stays unverified.
        let mut answers: Vec<String> = positions.iter().map(|ix| words[*ix].clone()).collect();
        let right = answers.clone();
        answers[1] = if right[1] == "zoo" { "abandon" } else { "zoo" }.to_string();
        fill(answers, cx);
        assert!(!disabled(cx));
        click(window, "verify-submit", cx);
        wait_until(cx, |cx| shows(window, "verify-error", cx));
        assert!(!node.run(|state| async move { api::is_seed_phrase_backed_up(&state).await }));

        // Spaces and capitals are ignored.
        let typed = right
            .iter()
            .map(|word| format!(" {} ", word.to_uppercase()));
        fill(typed.collect(), cx);
        click(window, "verify-submit", cx);
        wait_until(cx, |cx| !shows(window, "verify-submit", cx));
        assert!(node.run(|state| async move { api::is_seed_phrase_backed_up(&state).await }));
        assert_eq!(view.read_with(cx, |view, _| view.backed_up), Some(true));
        assert!(view.read_with(cx, |view, _| view.verification.is_none()));
        assert!(!shows(window, "backup-reminder", cx));
    }
}
