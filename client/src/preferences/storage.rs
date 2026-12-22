//! The Storage section of the Preferences page: whose pictures load by themselves, how
//! long downloaded media is kept, and its cleanup.

use super::PreferencesView;
use crate::bridge::Node;
use crate::translate::{text, tr, tr_key, tr_n};
use crate::util::format_size;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    TestSupportExt, div, prelude::*,
};
use node::api;

/// The choices of how long downloaded media is kept, in days (`None`: forever), the node
/// accepting a week or more.
const RETENTIONS: [(Option<u32>, &str); 5] = [
    (Some(7), tr_key!("1 week")),
    (Some(30), tr_key!("1 month")),
    (Some(90), tr_key!("3 months")),
    (Some(365), tr_key!("1 year")),
    (None, tr_key!("Forever")),
];

/// The choices of whose pictures load without a click, with their labels.
const AUTO_LOADS: [(api::MediaAutoLoad, &str); 3] = [
    (api::MediaAutoLoad::Always, tr_key!("Always")),
    (api::MediaAutoLoad::Follows, tr_key!("From people I follow")),
    (api::MediaAutoLoad::Never, tr_key!("Never")),
];

/// The element id of the retention choice `days`.
fn retention_id(days: Option<u32>) -> SharedString {
    match days {
        Some(days) => format!("retention-{days}").into(),
        None => "retention-forever".into(),
    }
}

/// How long downloaded media is kept, the media stored, and the cleanup.
#[derive(Default)]
pub(super) struct MediaStorage {
    /// The stored retention, once read.
    retention: Option<Option<u32>>,
    /// Whose pictures load without a click, once read.
    auto_load: Option<api::MediaAutoLoad>,
    saving: bool,
    usage: Option<api::MediaUsage>,
    cleaning: bool,
    /// What the last cleanup removed, or why it failed.
    status: Option<SharedString>,
    error: Option<SharedString>,
}

impl PreferencesView {
    /// Read the retention of downloaded media and the media stored.
    pub(super) fn load_media(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move {
            let retention = api::get_media_retention_days(&state).await?;
            let auto_load = api::get_media_auto_load(&state).await?;
            let usage = api::get_media_usage(&state).await?;
            Ok((retention, auto_load, usage))
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((retention, auto_load, usage)) => {
                        this.media.error = None;
                        this.media.retention = Some(retention);
                        this.media.auto_load = Some(auto_load);
                        this.media.usage = Some(usage);
                    }
                    Err(e) => {
                        this.media.error = Some(tr!("Failed to load storage: {error}", error = e))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Keep downloaded media for `days` (`None`: forever).
    fn choose_retention(&mut self, days: Option<u32>, cx: &mut Context<Self>) {
        if self.media.saving || self.media.retention.is_none_or(|stored| stored == days) {
            return;
        }
        self.media.saving = true;
        self.media.error = None;
        let set = Node::global(cx)
            .call(move |state| async move { api::set_media_retention_days(&state, days).await });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.media.saving = false;
                match result {
                    Ok(()) => this.media.retention = Some(days),
                    Err(e) => this.media.error = Some(tr!("Error: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Choose whose pictures load without a click. The pictures held so far are asked for
    /// again, so that a wider choice shows them.
    fn choose_auto_load(&mut self, choice: api::MediaAutoLoad, cx: &mut Context<Self>) {
        if self.media.saving || self.media.auto_load.is_none_or(|stored| stored == choice) {
            return;
        }
        self.media.saving = true;
        self.media.error = None;
        let set = Node::global(cx)
            .call(move |state| async move { api::set_media_auto_load(&state, choice).await });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.media.saving = false;
                match result {
                    Ok(()) => {
                        this.media.auto_load = Some(choice);
                        crate::app::load_held_pictures(cx);
                    }
                    Err(e) => this.media.error = Some(tr!("Error: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Remove the downloaded media older than the retention now.
    fn clean_up_media(&mut self, cx: &mut Context<Self>) {
        if self.media.cleaning {
            return;
        }
        self.media.cleaning = true;
        self.media.status = None;
        let clean = Node::global(cx).call(|state| async move {
            let report = api::clean_up_media(&state).await?;
            Ok(report)
        });
        cx.spawn(async move |this, cx| {
            let result = clean.await;
            let _ = this.update(cx, |this, cx| {
                this.media.cleaning = false;
                this.media.status = Some(match result {
                    Ok(report) if report.removed == 0 => tr!("Nothing to remove."),
                    Ok(report) => tr_n!(
                        "Removed {n} file ({size}).",
                        "Removed {n} files ({size}).",
                        n = report.removed,
                        size = format_size(report.bytes)
                    ),
                    Err(e) => tr!("Error: {error}", error = e),
                });
                this.load_media(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn storage(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let media = &self.media;
        let choices = RETENTIONS.into_iter().map(|(days, label)| {
            let button = Button::new(retention_id(days))
                .label(text(label))
                .small()
                .disabled(media.retention.is_none() || media.saving);
            let button = if media.retention == Some(days) {
                button.primary()
            } else {
                button.ghost()
            };
            button.on_click(cx.listener(move |this, _, _, cx| this.choose_retention(days, cx)))
        });
        let auto_loads = AUTO_LOADS.into_iter().map(|(choice, label)| {
            let button = Button::new(SharedString::from(format!("auto-load-{}", choice.as_str())))
                .label(text(label))
                .small()
                .disabled(media.auto_load.is_none() || media.saving);
            let button = if media.auto_load == Some(choice) {
                button.primary()
            } else {
                button.ghost()
            };
            button.on_click(cx.listener(move |this, _, _, cx| this.choose_auto_load(choice, cx)))
        });
        let usage = match media.usage {
            Some(usage) => tr_n!(
                "Media on this device: {n} file, {size}.",
                "Media on this device: {n} files, {size}.",
                n = usage.files,
                size = format_size(usage.bytes)
            ),
            None => tr!("Media on this device: ..."),
        };
        Self::section(&tr!("Storage"), cx)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Load pictures automatically")),
            )
            .child(h_flex().gap_1().flex_wrap().children(auto_loads))
            .child(div().text_sm().text_color(muted).child(tr!(
                "Loading a picture connects this device to a device of its author, which \
                 learns this device's address and that the post was shown here. A picture \
                 that is held back has a Load button. Profile pictures and pictures this \
                 device already holds are always shown."
            )))
            .child(div().text_sm().text_color(muted).child(tr!(
                "Pictures and videos of other people are downloaded when shown and kept \
                 forever, or removed once they are older than the time chosen here; shown \
                 again, they are downloaded again. Your own media and the media of \
                 bookmarked posts are always kept."
            )))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Keep downloaded media for")),
            )
            .child(h_flex().gap_1().flex_wrap().children(choices))
            .child(
                div()
                    .id("media-usage")
                    .test_support()
                    .text_sm()
                    .child(usage),
            )
            .when_some(media.status.clone(), |section, status| {
                section.child(
                    div()
                        .id("media-cleanup-status")
                        .test_support()
                        .text_sm()
                        .child(status),
                )
            })
            .when_some(media.error.clone(), |section, error| {
                section.child(div().text_sm().text_color(danger).child(error))
            })
            .child(
                Button::new("clean-up-media")
                    .label(if media.cleaning {
                        tr!("Cleaning up...")
                    } else {
                        tr!("Clean up now")
                    })
                    .small()
                    .outline()
                    .disabled(media.cleaning)
                    .on_click(cx.listener(|this, _, _, cx| this.clean_up_media(cx))),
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

    /// The retention of downloaded media is chosen from a week to forever and stored by
    /// the node, as is whose pictures load by themselves; a cleanup asked for shows what
    /// it removed.
    #[gpui_kit::test]
    fn downloaded_media_is_kept_for_the_chosen_time_and_cleaned_up_on_request(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| {
                view.media.retention.is_some() && view.media.usage.is_some()
            })
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.media.retention),
            Some(None),
            "kept forever by default"
        );

        for (days, id) in [(Some(7), "retention-7"), (None, "retention-forever")] {
            reveal(window, "preferences-page", id, cx);
            click(window, id, cx);
            wait_until(cx, |cx| {
                view.read_with(cx, |view, _| view.media.retention == Some(days))
            });
            let stored =
                node.run(|state| async move { api::get_media_retention_days(&state).await });
            assert_eq!(stored, days);
        }

        // Whose pictures load by themselves: everyone's unless chosen otherwise.
        use api::MediaAutoLoad;
        assert_eq!(
            view.read_with(cx, |view, _| view.media.auto_load),
            Some(MediaAutoLoad::Always)
        );
        for (choice, id) in [
            (MediaAutoLoad::Follows, "auto-load-follows"),
            (MediaAutoLoad::Never, "auto-load-never"),
            (MediaAutoLoad::Always, "auto-load-always"),
        ] {
            reveal(window, "preferences-page", id, cx);
            click(window, id, cx);
            wait_until(cx, |cx| {
                view.read_with(cx, |view, _| view.media.auto_load == Some(choice))
            });
            let stored = node.run(|state| async move { api::get_media_auto_load(&state).await });
            assert_eq!(stored, choice);
        }

        reveal(window, "preferences-page", "clean-up-media", cx);
        click(window, "clean-up-media", cx);
        wait_until(cx, |cx| shows(window, "media-cleanup-status", cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.media.status.clone()),
            Some("Nothing to remove.".into())
        );
        assert!(shows(window, "media-usage", cx));
    }
}
