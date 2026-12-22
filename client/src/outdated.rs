//! The window's content when the node refused the database as one made by an earlier
//! version whose schema this version does not upgrade (`AppError::OutdatedDatabase`): it
//! offers to set the database aside and start with an empty one, or to quit.

use crate::translate::tr;
use crate::{Started, start_node};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, h_flex, v_flex};
use gpui_kit::{
    App, Context, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*, rems,
};
use std::path::PathBuf;

/// Called with the node once it started on the empty database.
pub type OnStarted = Box<dyn FnOnce(Started, &mut Window, &mut App)>;

pub struct OutdatedDatabaseView {
    data_dir: PathBuf,
    on_started: Option<OnStarted>,
    starting: bool,
    error: Option<SharedString>,
}

impl OutdatedDatabaseView {
    pub fn new(data_dir: PathBuf, on_started: OnStarted) -> Self {
        Self {
            data_dir,
            on_started: Some(on_started),
            starting: false,
            error: None,
        }
    }

    /// Moves the database aside and starts the node, off the main thread: starting binds
    /// the network and opens the blob store.
    fn start_fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.starting {
            return;
        }
        self.starting = true;
        self.error = None;
        cx.notify();
        let data_dir = self.data_dir.clone();
        let started = cx.background_spawn(async move {
            node::set_aside_database(&data_dir).map_err(|e| e.to_string())?;
            start_node(data_dir).map_err(|e| e.to_string())
        });
        cx.spawn_in(window, async move |this, cx| {
            let started = started.await;
            let Ok(on_started) = this.update(cx, |this, cx| match started {
                Ok(started) => this
                    .on_started
                    .take()
                    .map(|on_started| (on_started, started)),
                Err(e) => {
                    log::error!("starting with an empty database failed: {e}");
                    this.starting = false;
                    this.error = Some(e.into());
                    cx.notify();
                    None
                }
            }) else {
                return;
            };
            if let Some((on_started, started)) = on_started {
                // Outside the view's update: `on_started` replaces the window's content.
                let _ = cx.update(|window, cx| on_started(started, window, cx));
            }
        })
        .detach();
    }
}

impl Render for OutdatedDatabaseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let margin = rems(1.).to_pixels(window.rem_size());
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w(rems(30.))
                    .max_w(window.viewport_size().width - margin * 2.)
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!("This database is from an earlier version")),
                    )
                    .child(
                        div()
                            .id("outdated-detail")
                            .test_support()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(tr!(
                                "This version of Proscenium cannot upgrade the database an \
                                 earlier version left on this device. Start fresh moves it into \
                                 a folder in the data directory and starts with an empty one. \
                                 Your identity is kept; posts, follows, messages and settings \
                                 stored on this device are not carried over."
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .font_family(theme.mono_font_family.clone())
                            .child(self.data_dir.display().to_string()),
                    )
                    .children(self.error.clone().map(|error| {
                        div()
                            .id("outdated-error")
                            .test_support()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(error)
                    }))
                    .child(
                        h_flex()
                            .pt_2()
                            .gap_2()
                            .flex_wrap()
                            .justify_end()
                            .child(
                                Button::new("outdated-quit")
                                    .label(tr!("Quit"))
                                    .outline()
                                    .on_click(|_, _, cx| cx.quit()),
                            )
                            .child(
                                Button::new("outdated-start-fresh")
                                    .label(if self.starting {
                                        tr!("Starting...")
                                    } else {
                                        tr!("Start fresh")
                                    })
                                    .primary()
                                    .disabled(self.starting)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.start_fresh(window, cx)
                                    })),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{click, shows};
    use crate::bridge::Node;
    use crate::test_node::wait_until;
    use crate::{Opening, RuntimeSlot, launch, links};
    use gpui_kit::{TestAppContext, WindowOptions};

    #[gpui_kit::test]
    fn start_fresh_sets_the_database_aside_and_shows_the_app(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temporary directory");
        let database = dir.path().join("social.db");
        std::fs::write(&database, b"an earlier version's database").expect("write");
        let runtime = RuntimeSlot::default();
        let (_incoming, incoming_receiver) = links::channel();
        cx.update(|cx| {
            launch(
                crate::accounts::Accounts::load(dir.path().to_path_buf()),
                Opening::OutdatedDatabase(dir.path().to_path_buf()),
                runtime.clone(),
                incoming_receiver,
                WindowOptions::default(),
                cx,
            )
        });
        cx.run_until_parked();
        let window = cx.update(|cx| cx.windows()[0]);
        assert!(shows(window, "outdated-detail", cx));
        assert!(runtime.borrow().is_none());

        cx.executor().allow_parking();
        click(window, "outdated-start-fresh", cx);
        // An empty database has no accepted terms: the app asks for them first.
        wait_until(cx, |cx| shows(window, "terms-acceptance", cx));
        assert!(!shows(window, "outdated-detail", cx));
        assert!(runtime.borrow().is_some());
        let set_aside: Vec<_> = std::fs::read_dir(dir.path())
            .expect("data directory")
            .filter_map(|entry| {
                let path = entry.expect("entry").path();
                let name = path.file_name()?.to_str()?.to_owned();
                name.starts_with("old-database-").then_some(path)
            })
            .collect();
        assert_eq!(set_aside.len(), 1);
        assert_eq!(
            std::fs::read(set_aside[0].join("social.db")).expect("set-aside database"),
            b"an earlier version's database"
        );

        cx.update(|cx| Node::global(cx).shutdown_blocking());
        drop(runtime.take());
    }
}
