//! The Application section and the Danger Zone of the Preferences page: running in the
//! background where that is a choice (Android), checking for updates where the app does
//! that (desktops), quitting, and deleting all data.

use super::PreferencesView;
use crate::background;
use crate::bridge::Node;
use crate::translate::tr;
use crate::updates;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    TestSupportExt, div, prelude::*,
};
use node::api;

/// Whether the app keeps running off screen (`background`).
#[derive(Default)]
pub(super) struct KeptRunning {
    /// The stored choice, once read.
    stored: Option<bool>,
    saving: bool,
    error: Option<SharedString>,
}

impl PreferencesView {
    /// Read whether the app keeps running off screen, where that is a choice.
    pub(super) fn load_background(&mut self, cx: &mut Context<Self>) {
        if !background::supported(cx) {
            return;
        }
        let fetch =
            Node::global(cx).call(|state| async move { api::get_run_in_background(&state).await });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(stored) => this.background.stored = Some(stored),
                    Err(e) => this.background.error = Some(tr!("Error: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Store the other choice of whether the app keeps running off screen, then start or
    /// stop doing so.
    fn flip_background(&mut self, cx: &mut Context<Self>) {
        let Some(stored) = self.background.stored else {
            return;
        };
        if self.background.saving {
            return;
        }
        let next = !stored;
        self.background.saving = true;
        self.background.error = None;
        let set = Node::global(cx)
            .call(move |state| async move { api::set_run_in_background(&state, next).await });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.background.saving = false;
                let kept = result.map_err(|e| e.to_string()).and_then(|()| {
                    this.background.stored = Some(next);
                    background::keep(next, cx)
                });
                if let Err(e) = kept {
                    this.background.error = Some(tr!("Error: {error}", error = e));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Quitting, and before it what the app receives while it is not on screen: all of
    /// it on a desktop, and on Android what the user chooses here.
    pub(super) fn application(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let section = Self::section(&tr!("Application"), cx);
        let section = if background::supported(cx) {
            let kept = &self.background;
            section
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(tr!("Keep running in the background")),
                                )
                                .child(div().text_sm().text_color(muted).child(tr!(
                                    "Messages, mentions and posts keep arriving after you \
                                     leave the app, and their notifications appear. The \
                                     system shows a notification while Proscenium runs this \
                                     way, and the app uses more battery. Swiping Proscenium \
                                     away from the recent apps, or restarting the phone, \
                                     stops it until you open it again."
                                ))),
                        )
                        .child(
                            Switch::new("run-in-background")
                                .checked(kept.stored.unwrap_or(true))
                                .disabled(kept.stored.is_none() || kept.saving)
                                .on_click(cx.listener(|this, _, _, cx| this.flip_background(cx))),
                        ),
                )
                .when_some(kept.error.clone(), |section, error| {
                    section.child(
                        div()
                            .id("run-in-background-error")
                            .test_support()
                            .text_sm()
                            .text_color(danger)
                            .child(error),
                    )
                })
        } else {
            section.child(div().text_sm().text_color(muted).child(tr!(
                "Closing the window quits Proscenium; messages and calls arrive while it runs."
            )))
        };
        section
            .children(self.updates(cx))
            .child(
                div()
                    .id("app-version")
                    .test_support()
                    .text_sm()
                    .text_color(muted)
                    .child(tr!("Version {version}", version = updates::CURRENT)),
            )
            .child(
                Button::new("quit-app")
                    .label(tr!("Quit Proscenium"))
                    .small()
                    .outline()
                    .on_click(|_, _, cx| cx.quit()),
            )
            .into_any_element()
    }

    /// The switch of the check for newer versions, where the app makes one.
    fn updates(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let shared = updates::shared(cx)?;
        let updates = shared.read(cx);
        let theme = cx.theme();
        let switch = Switch::new("check-for-updates")
            .checked(updates.enabled())
            .disabled(updates.changeable().is_none())
            .on_click({
                let shared = shared.clone();
                move |_, _, cx| shared.update(cx, |updates, cx| updates.flip(cx))
            });
        let row = h_flex()
            .gap_3()
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!("Check for updates")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(tr!(
                                "Once a day, Proscenium asks GitHub whether a newer version is \
                                 out, and tells you if there is one. GitHub receives your IP \
                                 address, and nothing about your identity."
                            )),
                    ),
            )
            .child(switch);
        let error = updates.error().map(|error| {
            div()
                .id("check-for-updates-error")
                .test_support()
                .text_sm()
                .text_color(theme.danger)
                .child(error)
        });
        Some(
            v_flex()
                .gap_2()
                .child(row)
                .children(error)
                .into_any_element(),
        )
    }

    /// Delete all data on this device once the user confirms the node's question; the
    /// node then restarts the app.
    fn wipe(&mut self, cx: &mut Context<Self>) {
        if self.wiping {
            return;
        }
        self.wiping = true;
        self.wipe_status = None;
        let wipe = Node::global(cx).call(|state| async move { api::wipe_all_data(&state).await });
        cx.spawn(async move |this, cx| {
            let result = wipe.await;
            let _ = this.update(cx, |this, cx| {
                this.wiping = false;
                this.wipe_status = match result {
                    Ok(()) => Some(tr!("All data deleted. The app is restarting.")),
                    Err(e) if e.to_string() == "cancelled" => None,
                    Err(e) => Some(tr!("Error: {error}", error = e)),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn danger_zone(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        Self::section(&tr!("Danger Zone"), cx)
            .child(div().text_sm().text_color(muted).child(tr!(
                "Delete all posts, messages, follows, notifications, bookmarks, preferences \
                 and downloaded media stored on this device, then restart the app. Your \
                 identity keys, your profile, the settings for sharing your follow lists and \
                 the list of your devices are kept. Copies that other peers or servers \
                 already hold are not deleted."
            )))
            .when_some(self.wipe_status.clone(), |section, status| {
                section.child(
                    div()
                        .id("wipe-status")
                        .test_support()
                        .text_sm()
                        .child(status),
                )
            })
            .child(
                Button::new("wipe-data")
                    .label(if self.wiping {
                        tr!("Deleting...")
                    } else {
                        tr!("Delete all data")
                    })
                    .small()
                    .danger()
                    .disabled(self.wiping)
                    .on_click(cx.listener(|this, _, _, cx| this.wipe(cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;

    /// An app that has to ask the system to keep running off screen has a switch for it,
    /// on until turned off: flipping it stores the choice and starts or stops running.
    /// Another app has no such switch.
    #[gpui_kit::test]
    fn running_in_the_background_is_turned_off_and_on(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| view.read_with(cx, |view, _| view.privacy_loaded));
        reveal(window, "preferences-page", "quit-app", cx);
        assert!(!shows(window, "run-in-background", cx));

        let asked = crate::background::tests::record(cx);
        view.update(cx, |view, cx| view.reload(cx));
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.background.stored.is_some())
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.background.stored),
            Some(true)
        );
        for kept in [false, true] {
            reveal(window, "preferences-page", "run-in-background", cx);
            click(window, "run-in-background", cx);
            wait_until(cx, |cx| {
                view.read_with(cx, |view, _| view.background.stored == Some(kept))
            });
            let stored = node.run(|state| async move { api::get_run_in_background(&state).await });
            assert_eq!(stored, kept);
        }
        assert_eq!(*asked.borrow(), [false, true]);
        assert!(!shows(window, "run-in-background-error", cx));
    }
}
