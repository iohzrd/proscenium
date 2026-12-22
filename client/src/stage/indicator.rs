//! The bar shown on other pages while the user is in a stage.

use super::model::*;
use crate::app::open_stage;
use crate::translate::{tr, tr_key};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex};
use gpui_kit::{
    App, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Task, TestSupportExt, Window, div, prelude::*,
};
use node::error::CmdResult;
use protocol::StageRole;

/// The bar shown on other pages while the user is in a stage: its title and the user's
/// role (which open the stage page), Mute for a speaker, and Leave, or End for the host.
pub struct StageIndicator {
    pub(super) model: Entity<StageModel>,
    pub(super) busy: bool,
    pub(super) error: Option<SharedString>,
    pub(super) _observe: Subscription,
}

impl StageIndicator {
    pub fn new(model: Entity<StageModel>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            busy: false,
            error: None,
            _observe: observe,
        }
    }

    pub fn shown(&self, cx: &App) -> bool {
        self.model.read(cx).stage.is_some()
    }

    pub(super) fn run(
        &mut self,
        failure: &'static str,
        action: impl FnOnce(&mut StageModel, &mut Context<StageModel>) -> Task<CmdResult<()>>,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let task = self.model.update(cx, action);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(e) = result {
                    this.error = Some(crate::translate::format(
                        failure,
                        &[("error", &e as &dyn std::fmt::Display)],
                    ));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for StageIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let Some(stage) = model.stage.as_ref() else {
            return div().into_any_element();
        };
        let host_muted = model.host_muted();
        let muted = stage.self_muted || host_muted;
        let theme = cx.theme();
        let (border, danger, muted_color, surface) = (
            theme.border,
            theme.danger,
            theme.muted_foreground,
            theme.secondary,
        );
        let leave = if stage.my_role == StageRole::Host {
            tr!("End")
        } else {
            tr!("Leave")
        };
        let speaker = can_speak(stage.my_role);
        let (title, role) = (stage.title.clone(), role_label(stage.my_role));
        h_flex()
            .id("stage-indicator")
            .test_support()
            .gap_2()
            .px_3()
            .py_1p5()
            .items_center()
            .border_b_1()
            .border_color(border)
            .bg(surface)
            .child(div().size_2().rounded_full().bg(danger))
            .child(
                h_flex()
                    .id("indicator-open")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .cursor_pointer()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_xs().text_color(muted_color).child(role))
                    .on_click(|_, _, cx| open_stage(None, cx)),
            )
            .when_some(self.error.clone(), |bar, error| {
                bar.child(
                    div()
                        .id("indicator-error")
                        .test_support()
                        .text_xs()
                        .text_color(danger)
                        .child(error),
                )
            })
            .when(speaker, |bar| {
                bar.child(
                    Button::new("indicator-mute")
                        .label(if host_muted {
                            tr!("Muted by host")
                        } else if muted {
                            tr!("Unmute")
                        } else {
                            tr!("Mute")
                        })
                        .xsmall()
                        .outline()
                        .disabled(self.busy || host_muted)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run(
                                tr_key!("Mute failed: {error}"),
                                |model, cx| model.toggle_mute(cx),
                                cx,
                            )
                        })),
                )
            })
            .child(
                Button::new("indicator-leave")
                    .label(leave)
                    .xsmall()
                    .danger()
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run(
                            tr_key!("Leave failed: {error}"),
                            move |model, cx| model.exit(false, cx),
                            cx,
                        )
                    })),
            )
            .into_any_element()
    }
}
