//! The Identity and the Servers sections of the Preferences page.

use super::PreferencesView;
use crate::align::AlignLabel;
use crate::app::open_servers;
use crate::bridge::Node;
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, Size, h_flex};
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, TestSupportExt, div,
    prelude::*, rems,
};

impl PreferencesView {
    pub(super) fn identity(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
        let row =
            |key: &'static str,
             label: SharedString,
             value: Option<String>,
             cx: &mut Context<Self>| {
                let copied = self.copied == Some(key);
                // A value with too little room beside the label goes on a line of its own.
                h_flex()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .items_center()
                    .child(
                        div()
                            .flex_none()
                            .w(rems(5.625))
                            .text_color(muted)
                            .child(label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("pref-{key}")))
                            .test_support()
                            .flex_1()
                            .min_w(rems(10.))
                            .text_sm()
                            .font_family(mono.clone())
                            .child(value.clone().unwrap_or_else(|| "...".into())),
                    )
                    .when_some(value, |row, value| {
                        row.child(
                            Button::new(SharedString::from(format!("copy-{key}")))
                                .label(if copied { tr!("Copied") } else { tr!("Copy") })
                                .ghost()
                                .label_at_end(Size::Small)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy(key, value.clone(), cx)
                                })),
                        )
                    })
            };
        let pubkey = Node::global(cx).pubkey().to_string();
        let node_id = self.node_id.as_ref().map(ToString::to_string);
        Self::section(&tr!("Identity"), cx)
            .child(row("node-id", tr!("Node ID"), node_id, cx))
            .child(row("pubkey", tr!("Public Key"), Some(pubkey), cx))
            .child(div().text_xs().text_color(muted).child(tr!(
                "Node ID is your transport address (share to connect). Public Key is your \
                 permanent identity."
            )))
            .into_any_element()
    }

    pub(super) fn servers(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let list: Vec<AnyElement> = if self.servers.is_empty() {
            vec![
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(tr!("No servers added."))
                    .into_any_element(),
            ]
        } else {
            self.servers
                .iter()
                .map(|server| {
                    let name = if server.name.is_empty() {
                        server.url.clone()
                    } else {
                        server.name.clone()
                    };
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(div().child(name))
                        .when(server.registered_at.is_some(), |row| {
                            row.child(div().text_xs().text_color(muted).child(tr!("Registered")))
                        })
                        .into_any_element()
                })
                .collect()
        };
        Self::section(&tr!("Discovery Servers"), cx)
            .children(list)
            .child(
                Button::new("manage-servers")
                    .label(tr!("Manage servers"))
                    .small()
                    .outline()
                    .on_click(|_, _, cx| open_servers(cx)),
            )
            .into_any_element()
    }
}
