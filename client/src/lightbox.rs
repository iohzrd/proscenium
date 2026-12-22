use crate::bridge::Node;
use crate::cache::{Cache, Media};
use crate::pictures::Fit;
use crate::translate::tr;
use crate::util::{fit, sanitize_filename};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    App, Context, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent, ParentElement,
    PromptLevel, Render, SharedString, Styled, TestSupportExt, Window, div, hsla, img, prelude::*,
    size,
};
use node::api;
use node::error::AppError;
use protocol::MediaAttachment;
use std::future::Future;
#[cfg(not(target_os = "android"))]
use std::path::PathBuf;

pub enum LightboxEvent {
    Close,
}

/// A picture shown over the whole window: Escape, Close or a click beside the picture
/// closes it, and Save as stores it in a file.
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
        let cache = self.cache.read(cx);
        let picture = match cache.media(&self.attachment.ticket) {
            Some(Media::Ready(natural)) => {
                let shown = fit(*natural, room);
                let picture = cache.picture(&self.attachment.ticket, Fit::Full);
                div()
                    .id("lightbox-image")
                    .test_support()
                    .w(shown.width)
                    .h(shown.height)
                    .children(picture.map(|source| img(source).size_full()))
                    // A click on the picture itself does not close it.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .into_any_element()
            }
            _ => div()
                .text_color(theme.muted_foreground)
                .child(tr!("Loading image..."))
                .into_any_element(),
        };
        let link = |id: &'static str, label: SharedString| {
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
                    .child(link("lightbox-save", tr!("Save as...")).on_click(
                        move |_, window, cx| {
                            cx.stop_propagation();
                            save_attachment(&attachment, window, cx);
                        },
                    ))
                    .child(link("lightbox-close", tr!("Close")).on_click(cx.listener(
                        |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(LightboxEvent::Close);
                        },
                    ))),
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
    let name = sanitize_filename(&attachment.filename);
    let chosen = ask_destination(&name, &attachment.mime_type, cx);
    let node = Node::global(cx);
    let ticket = attachment.ticket.clone();
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let saved = match chosen.await {
            Ok(Some(destination)) => {
                node.call(move |state| async move {
                    let bytes = api::fetch_blob_bytes(&state, ticket, None).await?;
                    tokio::task::spawn_blocking(move || destination.write(&bytes))
                        .await
                        .map_err(|e| AppError::Other(format!("task join error: {e}")))?
                        .map_err(AppError::Other)
                })
                .await
            }
            Ok(None) => return,
            Err(e) => Err(AppError::Other(e)),
        };
        if let Err(e) = saved {
            log::warn!("saving an attachment: {e}");
            let _ = window.update(cx, |_, window, cx| {
                let detail = e.to_string();
                // The answer is not needed: the dialog only reports.
                drop(window.prompt(
                    PromptLevel::Critical,
                    &tr!("Saving failed"),
                    Some(&detail),
                    &[tr!("OK").as_ref()],
                    cx,
                ));
            });
        }
    })
    .detach();
}

/// Where a saved file goes.
enum Destination {
    /// A path chosen in the desktop's save dialog.
    #[cfg(not(target_os = "android"))]
    Path(PathBuf),
    /// A document created through Android's save dialog, open for writing. It has a
    /// content URI rather than a path.
    #[cfg(target_os = "android")]
    Document(std::fs::File),
}

impl Destination {
    fn write(self, bytes: &[u8]) -> Result<(), String> {
        match self {
            #[cfg(not(target_os = "android"))]
            Self::Path(path) => std::fs::write(&path, bytes).map_err(|e| {
                tr!("writing {path}: {error}", path = path.display(), error = e).to_string()
            }),
            // No `sync_all`: a provider can hand out a pipe, on which it fails after the
            // bytes were written. Closing the file completes the document.
            #[cfg(target_os = "android")]
            Self::Document(mut file) => std::io::Write::write_all(&mut file, bytes)
                .map_err(|e| tr!("writing the document: {error}", error = e).to_string()),
        }
    }
}

/// Ask where to save a file named `name`, in the Downloads folder if there is one; `None`
/// when the user cancels.
#[cfg(not(target_os = "android"))]
fn ask_destination(
    name: &str,
    _mime_type: &str,
    cx: &mut App,
) -> impl Future<Output = Result<Option<Destination>, String>> + 'static {
    let directory = dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    let chosen = cx.prompt_for_new_path(&directory, Some(name));
    async move {
        match chosen.await {
            Ok(Ok(path)) => Ok(path.map(Destination::Path)),
            Ok(Err(e)) => Err(tr!("the save dialog failed: {error}", error = e).to_string()),
            Err(_) => Ok(None),
        }
    }
}

/// Ask through Android's save dialog where to create a document named `name` of the
/// type `mime_type`; `None` when the user cancels.
#[cfg(target_os = "android")]
fn ask_destination(
    name: &str,
    mime_type: &str,
    _cx: &mut App,
) -> impl Future<Output = Result<Option<Destination>, String>> + 'static {
    let chosen =
        gpui_mobile::android::document_picker::create_document(name, &document_type(mime_type));
    async move {
        match chosen.await {
            Ok(Ok(file)) => Ok(file.map(Destination::Document)),
            Ok(Err(e)) => Err(tr!("the save dialog failed: {error}", error = e).to_string()),
            Err(_) => Ok(None),
        }
    }
}

/// The type of a document to create for an attachment of the sender's `mime_type`:
/// without parameters, trimmed and in lowercase, if its type and subtype are names as
/// RFC 6838 section 4.2 restricts them, else `application/octet-stream`.
#[cfg_attr(
    not(any(target_os = "android", test)),
    expect(dead_code, reason = "only Android creates documents")
)]
fn document_type(mime_type: &str) -> String {
    fn restricted_name(name: &str) -> bool {
        let mut chars = name.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
            && name.len() <= 127
            && chars.all(|c| c.is_ascii_alphanumeric() || "!#$&-^_.+".contains(c))
    }
    let essence = mime_type.split(';').next().unwrap_or_default().trim();
    match essence.split_once('/') {
        Some((kind, subtype)) if restricted_name(kind) && restricted_name(subtype) => {
            essence.to_ascii_lowercase()
        }
        _ => "application/octet-stream".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, png_file, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, AppContext, TestAppContext, point, px};
    use node::api;

    fn press(window: AnyWindowHandle, key: &str, cx: &mut TestAppContext) {
        cx.update_window(window, |_, window, cx| window.press(key, cx))
            .expect("app window");
        cx.run_until_parked();
    }

    #[test]
    fn documents_are_created_with_the_attachment_type_when_it_is_well_formed() {
        use super::document_type;
        assert_eq!(document_type("image/png"), "image/png");
        assert_eq!(
            document_type(" Image/SVG+XML ; charset=utf-8"),
            "image/svg+xml"
        );
        assert_eq!(
            document_type("application/vnd.oasis.opendocument.text"),
            "application/vnd.oasis.opendocument.text"
        );
        for malformed in [
            "",
            "image",
            "image/",
            "*/*",
            "image/*",
            "image/png/x",
            "-image/png",
            "image/p ng",
            "image/p\u{e9}ng",
        ] {
            assert_eq!(
                document_type(malformed),
                "application/octet-stream",
                "{malformed}"
            );
        }
        let long = format!("image/{}", "a".repeat(128));
        assert_eq!(document_type(&long), "application/octet-stream");
        assert_eq!(
            document_type(&long[..long.len() - 1]),
            &long[..long.len() - 1]
        );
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
                api::NewPost {
                    content: "Look".into(),
                    media: vec![picture],
                    ..Default::default()
                },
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
