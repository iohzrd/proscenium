use crate::cache::{Cache, Media};
use crate::node::Node;
use crate::util::{fit, sanitize_filename};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    App, Context, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent, ParentElement,
    PromptLevel, Render, SharedString, Styled, TestSupportExt, Window, div, hsla, img, prelude::*,
    size,
};
use proscenium_core::api;
use proscenium_core::error::AppError;
use proscenium_types::MediaAttachment;
use std::path::PathBuf;

pub enum LightboxEvent {
    Close,
}

/// A picture shown over the whole window, as the Svelte lightbox: Escape, Close or a click
/// beside the picture closes it, and Save as stores it in a file.
pub struct Lightbox {
    attachment: MediaAttachment,
    cache: Entity<Cache>,
    focus: FocusHandle,
}

impl EventEmitter<LightboxEvent> for Lightbox {}

impl Lightbox {
    pub fn new(attachment: MediaAttachment, cache: Entity<Cache>, cx: &mut Context<Self>) -> Self {
        Self {
            attachment,
            cache,
            focus: cx.focus_handle(),
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }
}

impl Render for Lightbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let viewport = window.viewport_size();
        let room = size(viewport.width * 0.9, viewport.height * 0.8);
        let picture = match self.cache.read(cx).media(&self.attachment.ticket) {
            Some(Media::Ready(image, natural)) => {
                let shown = fit(*natural, room);
                div()
                    .id("lightbox-image")
                    .test_support()
                    .w(shown.width)
                    .h(shown.height)
                    .child(img(image.clone()).size_full())
                    // A click on the picture itself does not close it.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .into_any_element()
            }
            _ => div()
                .text_color(theme.muted_foreground)
                .child("Loading image...")
                .into_any_element(),
        };
        let link = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .test_support()
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .text_color(gpui_kit::white())
                .bg(hsla(0., 0., 1., 0.15))
                .cursor_pointer()
                .hover(|style| style.bg(hsla(0., 0., 1., 0.25)))
                .child(label)
        };
        let attachment = self.attachment.clone();
        v_flex()
            .id("lightbox")
            .test_support()
            .track_focus(&self.focus)
            .absolute()
            .inset_0()
            .occlude()
            .gap_3()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.85))
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(LightboxEvent::Close);
                }
            }))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(LightboxEvent::Close)))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        link("lightbox-save", "Save as...").on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            save_attachment(&attachment, window, cx);
                        }),
                    )
                    .child(
                        link("lightbox-close", "Close").on_click(cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(LightboxEvent::Close);
                        })),
                    ),
            )
            .child(picture)
            .child(
                div()
                    .text_sm()
                    .text_color(hsla(0., 0., 1., 0.7))
                    .child(SharedString::from(self.attachment.filename.clone())),
            )
    }
}

/// Ask where to save `attachment`, suggesting its name made safe, then write its bytes
/// there. A failure is shown in a dialog.
pub fn save_attachment(attachment: &MediaAttachment, window: &mut Window, cx: &mut App) {
    let directory = dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = sanitize_filename(&attachment.filename);
    let chosen = cx.prompt_for_new_path(&directory, Some(&name));
    let node = Node::global(cx);
    let ticket = attachment.ticket.clone();
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let saved = match chosen.await {
            Ok(Ok(Some(path))) => {
                node.call(move |state| async move {
                    let bytes = api::fetch_blob_bytes(&state, ticket, None).await?;
                    tokio::fs::write(&path, bytes)
                        .await
                        .map_err(|e| AppError::Other(format!("writing {}: {e}", path.display())))
                })
                .await
            }
            Ok(Ok(None)) | Err(_) => return,
            Ok(Err(e)) => Err(AppError::Other(format!("the save dialog failed: {e}"))),
        };
        if let Err(e) = saved {
            log::warn!("saving an attachment: {e}");
            let _ = window.update(cx, |_, window, cx| {
                let detail = e.to_string();
                // The answer is not needed: the dialog only reports.
                drop(window.prompt(
                    PromptLevel::Critical,
                    "Saving failed",
                    Some(&detail),
                    &["OK"],
                    cx,
                ));
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, png_file, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, AppContext, TestAppContext, point, px};
    use proscenium_core::api;

    fn press(window: AnyWindowHandle, key: &str, cx: &mut TestAppContext) {
        cx.update_window(window, |_, window, cx| window.press(key, cx))
            .expect("app window");
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn a_picture_opens_over_the_window_and_saves_to_a_file(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let dir = tempfile::tempdir().unwrap();
        let path = png_file(dir.path());
        let picture = node.run({
            let path = path.clone();
            move |state| async move { api::add_blob_from_file(&state, &path).await }
        });
        let hash = picture.hash.clone();
        node.run(move |state| async move {
            api::create_post(
                &state,
                "Look".into(),
                Some(vec![picture]),
                None,
                None,
                None,
                None,
            )
            .await
        });
        let (window, _app) = open(cx, node.take_events());
        let image = format!("image-{hash}");
        wait_until(cx, |cx| shows(window, &image, cx));

        // Escape closes it.
        click(window, &image, cx);
        cx.run_until_parked();
        assert!(shows(window, "lightbox", cx));
        press(window, "escape", cx);
        assert!(!shows(window, "lightbox", cx));

        // A click on the picture keeps it open; one beside it closes it.
        click(window, &image, cx);
        cx.run_until_parked();
        click(window, "lightbox-image", cx);
        cx.run_until_parked();
        assert!(shows(window, "lightbox", cx));
        cx.update_window(window, |_, window, cx| {
            window.click_at("lightbox", point(px(5.), px(5.)), cx)
        })
        .expect("app window");
        cx.run_until_parked();
        assert!(!shows(window, "lightbox", cx));

        // Save as writes the picture where the user chose.
        click(window, &image, cx);
        cx.run_until_parked();
        click(window, "lightbox-save", cx);
        cx.run_until_parked();
        assert!(cx.did_prompt_for_new_path());
        let target = dir.path().join("saved.png");
        cx.simulate_new_path_selection(|_| Some(target.clone()));
        wait_until(cx, |_| {
            std::fs::read(&target).ok() == Some(std::fs::read(&path).unwrap())
        });
        assert!(shows(window, "lightbox", cx));
        click(window, "lightbox-close", cx);
        cx.run_until_parked();
        assert!(!shows(window, "lightbox", cx));
    }
}
