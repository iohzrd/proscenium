//! The recovery phrase parts shared by Preferences and Welcome, as the Svelte client's
//! `SeedWordGrid` and `SeedVerification`: the words in a numbered grid, and the check
//! that the phrase was written down.

use crate::node::Node;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Disableable, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*, rems,
};
use proscenium_core::api;

/// How many words the check asks for, as many as the node requires.
const CHECKED_WORDS: usize = 3;
/// The number of words in a recovery phrase.
const PHRASE_WORDS: usize = 24;

/// The words of a phrase, numbered from 1, three to a row.
pub fn word_grid(words: &[String], cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (border, surface, muted, mono) = (
        theme.border,
        theme.secondary,
        theme.muted_foreground,
        theme.mono_font_family.clone(),
    );
    let cells: Vec<_> = words
        .iter()
        .enumerate()
        .map(|(ix, word)| {
            h_flex()
                .id(SharedString::from(format!("seed-word-{ix}")))
                .test_support()
                .gap_1p5()
                .px_2()
                .py_1p5()
                .min_w_0()
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(surface)
                .font_family(mono.clone())
                .text_sm()
                .child(
                    div()
                        .flex_none()
                        .w(rems(1.25))
                        .text_xs()
                        .text_color(muted)
                        .child((ix + 1).to_string()),
                )
                .child(Label::new(word.clone()))
        })
        .collect();
    div().grid().grid_cols(3).gap_2().children(cells)
}

pub enum VerificationEvent {
    Back,
    Verified,
}

/// Asks for three words of the phrase at random positions; once the node finds them
/// right, the phrase is marked as backed up.
pub struct Verification {
    /// Zero-based positions of the words asked for, in order.
    positions: Vec<usize>,
    inputs: Vec<Entity<InputState>>,
    error: Option<SharedString>,
    verifying: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<VerificationEvent> for Verification {}

impl Verification {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut positions =
            rand::seq::index::sample(&mut rand::rng(), PHRASE_WORDS, CHECKED_WORDS).into_vec();
        positions.sort_unstable();
        let inputs: Vec<_> = positions
            .iter()
            .map(|_| cx.new(|cx| InputState::new(window, cx).placeholder("Enter word")))
            .collect();
        let subscriptions = inputs
            .iter()
            .map(|input| {
                cx.subscribe_in(
                    input,
                    window,
                    |this, _, event: &InputEvent, _, cx| match event {
                        InputEvent::PressEnter { .. } => this.verify(cx),
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    },
                )
            })
            .collect();
        Self {
            positions,
            inputs,
            error: None,
            verifying: false,
            _subscriptions: subscriptions,
        }
    }

    /// The words typed, trimmed and lowercased, with their positions.
    fn checks(&self, cx: &App) -> Vec<(usize, String)> {
        self.positions
            .iter()
            .zip(&self.inputs)
            .map(|(position, input)| {
                (
                    *position,
                    input.read(cx).value().trim().to_lowercase().to_string(),
                )
            })
            .collect()
    }

    fn ready(&self, cx: &App) -> bool {
        !self.verifying && self.checks(cx).iter().all(|(_, word)| !word.is_empty())
    }

    fn verify(&mut self, cx: &mut Context<Self>) {
        if !self.ready(cx) {
            return;
        }
        self.verifying = true;
        self.error = None;
        let checks = self.checks(cx);
        let verify = Node::global(cx).call(move |state| async move {
            if !api::verify_seed_phrase_words(&state, checks).await? {
                return Ok(false);
            }
            api::mark_seed_phrase_backed_up(&state).await?;
            Ok(true)
        });
        cx.spawn(async move |this, cx| {
            let result = verify.await;
            let _ = this.update(cx, |this, cx| {
                this.verifying = false;
                match result {
                    Ok(true) => cx.emit(VerificationEvent::Verified),
                    Ok(false) => {
                        this.error =
                            Some("One or more words are incorrect. Please try again.".into())
                    }
                    Err(e) => this.error = Some(format!("Verification failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(test)]
    pub fn positions(&self) -> &[usize] {
        &self.positions
    }

    #[cfg(test)]
    pub fn inputs(&self) -> &[Entity<InputState>] {
        &self.inputs
    }
}

impl Render for Verification {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let fields =
            self.positions
                .iter()
                .zip(&self.inputs)
                .enumerate()
                .map(|(ix, (position, input))| {
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .id(SharedString::from(format!("verify-label-{ix}")))
                                .test_support()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(muted)
                                .child(format!("Word #{}", position + 1)),
                        )
                        .child(Input::new(input))
                });
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(muted).child(
                "Enter the following words from your recovery phrase to confirm you've saved \
                 it correctly.",
            ))
            .children(fields)
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("verify-error")
                        .test_support()
                        .text_sm()
                        .text_color(danger)
                        .child(error),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("verify-back")
                            .label("Back")
                            .outline()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(VerificationEvent::Back))),
                    )
                    .child(
                        Button::new("verify-submit")
                            .label(if self.verifying {
                                "Verifying..."
                            } else {
                                "Verify"
                            })
                            .primary()
                            .disabled(!self.ready(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.verify(cx))),
                    ),
            )
    }
}

#[cfg(test)]
pub mod tests {
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, AppContext, TestAppContext};

    /// The words painted in the phrase's grid, in order.
    pub fn shown_words(window: AnyWindowHandle, cx: &mut TestAppContext) -> Vec<String> {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let texts = gpui_kit::base::test_support::texts(window);
            (0..24)
                .map_while(|ix| {
                    let cell = gpui_kit::ElementId::Name(format!("seed-word-{ix}").into());
                    texts
                        .iter()
                        .find(|text| text.path().contains(&cell))
                        .map(|text| text.text().to_string())
                })
                .collect()
        })
        .expect("app window")
    }
}
