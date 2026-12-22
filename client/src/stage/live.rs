//! The cards of the stages followed users announce.

use super::model::*;
use crate::app::open_stage;
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement, SharedString, Styled, TestSupportExt,
    div, prelude::*, rems,
};
use protocol::now_millis;

/// The cards of the stages followed users announced, above the feed, each with Join,
/// which opens the stage page with its ticket filled in.
pub fn live_cards(model: &StageModel, cx: &App) -> Option<AnyElement> {
    if model.live.is_empty() {
        return None;
    }
    Some(
        v_flex()
            .gap_2()
            .px_4()
            .pt_3()
            .children(cards(model, "live", cx))
            .into_any_element(),
    )
}

/// The right sidebar: the same cards under a "Live Stages" heading, beside every page of
/// a wide window.
pub fn live_panel(model: &StageModel, cx: &App) -> Option<AnyElement> {
    if model.live.is_empty() {
        return None;
    }
    let theme = cx.theme();
    Some(
        v_flex()
            .id("live-panel")
            .test_support()
            .w(rems(17.5))
            .h_full()
            .flex_none()
            .gap_3()
            .p_4()
            .border_l_1()
            .border_color(theme.border)
            .overflow_y_scroll()
            .child(
                div()
                    .pb_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(tr!("LIVE STAGES")),
            )
            .children(cards(model, "panel", cx))
            .into_any_element(),
    )
}

/// The cards, with ids `{prefix}-{stage id}` and Join buttons `{prefix}-join-{stage id}`.
pub(super) fn cards<'a>(
    model: &'a StageModel,
    prefix: &'static str,
    cx: &'a App,
) -> impl Iterator<Item = AnyElement> + 'a {
    let theme = cx.theme();
    let (border, danger, muted) = (theme.border, theme.danger, theme.muted_foreground);
    let cache = model.cache.read(cx);
    let now = now_millis();
    model.live.iter().map(move |live| {
        let ticket = live.ticket.clone();
        h_flex()
            .id(SharedString::from(format!("{prefix}-{}", live.stage_id)))
            .test_support()
            .gap_3()
            .px_3()
            .py_2()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(border)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(danger)
                    .child(tr!("LIVE")),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(live.title.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "{prefix}-host-{}",
                                live.stage_id
                            )))
                            .test_support()
                            .child(
                                Label::new(format!(
                                    "{} · {}",
                                    cache.display_name(&live.host_pubkey),
                                    elapsed_label(live.started_at, now)
                                ))
                                .text_xs()
                                .text_color(muted)
                                .truncate(),
                            ),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!(
                    "{prefix}-join-{}",
                    live.stage_id
                )))
                .label(tr!("Join"))
                .small()
                .primary()
                .on_click(move |_, _, cx| open_stage(Some(ticket.clone()), cx)),
            )
            .into_any_element()
    })
}
