//! The app's prompts (`Window::prompt`), drawn in the window with the theme. GPUI asks
//! the platform for a prompt first; neither Linux nor Android has one, which leaves
//! GPUI's fallback, a fixed-width box whose message and detail do not wrap and are cut
//! off. Here they wrap, Escape answers with the Cancel button, and Enter with the first.

use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, EventEmitter, FocusHandle, Focusable, FontWeight, IntoElement,
    KeyDownEvent, ParentElement, PromptButton, PromptHandle, PromptLevel, PromptResponse, Render,
    RenderablePromptHandle, SharedString, Styled, TestSupportExt, Window, div, hsla, prelude::*,
    rems,
};

/// Draw the app's prompts with `PromptView`.
pub fn init(cx: &mut App) {
    cx.set_prompt_builder(build);
}

fn build(
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    answers: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let view = cx.new(|cx| PromptView {
        level,
        message: message.to_string().into(),
        detail: detail.map(|detail| detail.to_string().into()),
        answers: answers.to_vec(),
        focus: cx.focus_handle(),
    });
    handle.with_view(view, window, cx)
}

/// Whether `answer` is the Cancel button. GPUI knows it by its English label
/// (`PromptButton::from`), so a translated one is known by the translation of "Cancel".
fn is_cancel(answer: &PromptButton) -> bool {
    answer.is_cancel() || *answer.label() == tr!("Cancel")
}

pub struct PromptView {
    level: PromptLevel,
    message: SharedString,
    detail: Option<SharedString>,
    answers: Vec<PromptButton>,
    focus: FocusHandle,
}

impl EventEmitter<PromptResponse> for PromptView {}

impl Focusable for PromptView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PromptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let margin = rems(1.).to_pixels(window.rem_size());
        let buttons = self.answers.iter().enumerate().map(|(ix, answer)| {
            let button = Button::new(SharedString::from(format!("prompt-answer-{ix}")))
                .label(answer.label().clone())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(PromptResponse(ix));
                }));
            if is_cancel(answer) {
                button.outline()
            } else if self.level == PromptLevel::Critical {
                button.danger()
            } else {
                button.primary()
            }
        });
        div()
            .id("prompt")
            .test_support()
            .track_focus(&self.focus)
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.5))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let answer = match event.keystroke.key.as_str() {
                    "escape" => this.answers.iter().position(is_cancel),
                    "enter" => (!this.answers.is_empty()).then_some(0),
                    _ => None,
                };
                if let Some(answer) = answer {
                    cx.stop_propagation();
                    cx.emit(PromptResponse(answer));
                }
            }))
            .child(
                v_flex()
                    .w(rems(26.))
                    .max_w(window.viewport_size().width - margin * 2.)
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .text_color(theme.foreground)
                    .shadow_lg()
                    .child(
                        div()
                            .id("prompt-message")
                            .test_support()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.message.clone()),
                    )
                    .children(self.detail.clone().map(|detail| {
                        div()
                            .id("prompt-detail")
                            .test_support()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(detail)
                    }))
                    .child(
                        h_flex()
                            .pt_2()
                            .gap_2()
                            .flex_wrap()
                            .justify_end()
                            .children(buttons),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, shows};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Bounds, TestAppContext, WindowBounds, WindowOptions, px, size};

    struct Empty;

    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    #[gpui_kit::test]
    fn prompts_are_answered_by_their_buttons_and_keys(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(cx);
        });
        let opening = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(360.), px(640.)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Empty))
        });
        let (window, _) = crate::opened(opening, cx);
        let ask = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.prompt(
                    PromptLevel::Info,
                    "Follow this user?",
                    Some("A detail longer than one line of the prompt, which wraps."),
                    &["Follow", "Cancel"],
                    cx,
                )
            })
            .expect("window")
        };

        let mut answer = ask(cx);
        assert!(shows(window, "prompt-detail", cx));
        // The detail wraps inside the prompt, which fits the narrow window.
        let (message, detail, button) = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find("prompt-message").bounds(),
                    window.find("prompt-detail").bounds(),
                    window.find("prompt-answer-1").bounds(),
                )
            })
            .expect("window");
        // Smaller text than the one-line message, on more than one line.
        assert!(detail.size.height > message.size.height, "{detail:?}");
        assert!(detail.right() <= px(360.) && button.right() <= px(360.));
        click(window, "prompt-answer-0", cx);
        cx.run_until_parked();
        assert_eq!(answer.try_recv(), Ok(Some(0)));
        assert!(!shows(window, "prompt", cx));

        let mut answer = ask(cx);
        cx.simulate_keystrokes(window, "escape");
        assert_eq!(answer.try_recv(), Ok(Some(1)));
        let mut answer = ask(cx);
        cx.simulate_keystrokes(window, "enter");
        assert_eq!(answer.try_recv(), Ok(Some(0)));
    }
}
