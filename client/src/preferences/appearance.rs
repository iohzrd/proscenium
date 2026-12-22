//! The accent color and the interface size of the Preferences page.

use super::PreferencesView;
use crate::accent::{self, ACCENTS};
use crate::bridge::Node;
use crate::scale::{self, SCALES};
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, IntoElement, ParentElement, SharedString, Styled,
    TestSupportExt, div, prelude::*, rems,
};
use node::api;

impl PreferencesView {
    /// Apply the accent `name` and store it; storing is best effort.
    fn pick_accent(&mut self, name: &'static str, cx: &mut Context<Self>) {
        self.accent = name;
        accent::apply(name, cx);
        let store = Node::global(cx).call(move |state| async move {
            api::set_accent_color(&state, name.to_string()).await
        });
        cx.background_spawn(async move {
            if let Err(e) = store.await {
                log::warn!("storing the accent color: {e}");
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn accents(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (ring, border) = (theme.foreground, theme.border);
        let swatches = ACCENTS.iter().map(|accent| {
            let (name, label) = (accent.name, accent.label);
            div()
                .id(SharedString::from(format!("accent-{name}")))
                .test_support()
                .size(rems(1.75))
                .flex_none()
                .rounded_full()
                .bg(accent.color())
                .border_2()
                .border_color(if self.accent == name { ring } else { border })
                .cursor_pointer()
                .tooltip(move |window, cx| {
                    Tooltip::new(crate::translate::text(label)).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.pick_accent(name, cx)))
        });
        Self::section(&tr!("Accent Color"), cx)
            .child(h_flex().gap_2().flex_wrap().children(swatches))
            .into_any_element()
    }

    pub(super) fn interface_size(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let current = scale::current(cx);
        let sizes = SCALES.into_iter().map(|percent| {
            let button = Button::new(SharedString::from(format!("scale-{percent}")))
                .label(tr!("{percent}%", percent = percent))
                .small();
            let button = if percent == current {
                button.primary()
            } else {
                button.ghost()
            };
            button.on_click(cx.listener(move |_, _, _, cx| {
                scale::choose(percent, cx);
                cx.notify();
            }))
        });
        let shortcuts = if cfg!(target_os = "macos") {
            tr!("Cmd and + or - also change it, and Cmd and 0 restores the default.")
        } else {
            tr!("Ctrl and + or - also change it, and Ctrl and 0 restores the default.")
        };
        Self::section(&tr!("Interface Size"), cx)
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(tr!("The size of text and everything else in the window."))
                    .when(!gpui_kit::is_mobile(), |text| {
                        text.child(" ").child(shortcuts)
                    }),
            )
            .child(h_flex().gap_1().flex_wrap().children(sizes))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{TestAppContext, px};

    /// The interface size scales the controls, and the layout with them: a larger size
    /// gives the 1000-pixel window the narrow layout. It is stored, and the keys change it
    /// too.
    #[gpui_kit::test]
    fn the_interface_size_scales_the_layout(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            scale::init(cx);
        });
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, _) = open(cx, node.take_events());
        let bounds = |id: &str, cx: &mut TestAppContext| {
            let id = SharedString::from(id.to_string());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).bounds()
            })
            .expect("app window")
        };
        let stored =
            |node: &TestNode| node.run(|state| async move { api::get_ui_scale(&state).await });

        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| shows(window, "copy-pubkey", cx));
        let button = bounds("copy-pubkey", cx).size.height;
        reveal(window, "preferences-page", "scale-150", cx);
        click(window, "scale-150", cx);
        wait_until(cx, |_| stored(&node) == Some(150));
        assert_eq!(cx.update(|cx| scale::current(cx)), 150);
        let scaled = bounds("copy-pubkey", cx).size.height;
        assert!(
            (scaled / button - 1.5).abs() < 0.05,
            "{button:?} -> {scaled:?}"
        );
        assert!(!shows(window, "nav-more", cx), "still the sidebar layout");

        #[cfg(target_os = "macos")]
        let (larger, reset) = ("cmd-=", "cmd-0");
        #[cfg(not(target_os = "macos"))]
        let (larger, reset) = ("ctrl-=", "ctrl-0");
        cx.simulate_keystrokes(window, larger);
        wait_until(cx, |cx| shows(window, "nav-more", cx));
        assert_eq!(cx.update(|cx| scale::current(cx)), 175);
        wait_until(cx, |_| stored(&node) == Some(175));

        cx.simulate_keystrokes(window, reset);
        wait_until(cx, |cx| shows(window, "own-profile", cx));
        assert_eq!(cx.update(|cx| scale::current(cx)), scale::DEFAULT_SCALE);
        assert!((bounds("copy-pubkey", cx).size.height - button).abs() < px(0.5));
    }
}
