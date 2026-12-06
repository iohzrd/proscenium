use crate::cache::Cache;
use crate::node::Node;
use crate::post::attachment_view;
use crate::util::is_image;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::{
    App, ClipboardEntry, ClipboardItem, Context, Entity, Image, ImageFormat, IntoElement,
    ParentElement, PathPromptOptions, Render, SharedString, Styled, Window, div, prelude::*,
};
use proscenium_core::api;
use proscenium_core::error::AppError;
use proscenium_types::MediaAttachment;
use proscenium_types::validation::MAX_MEDIA_COUNT;
use std::path::PathBuf;

/// Files the user picked, dropped or pasted to send with a post or a message, added to the
/// node's blob store, each with a Remove button. At most `MAX_MEDIA_COUNT`.
pub struct Attachments {
    cache: Entity<Cache>,
    media: Vec<MediaAttachment>,
    /// Files being added to the blob store.
    uploading: usize,
    error: Option<SharedString>,
}

/// A file to add: one on disk, or pasted image bytes.
enum Source {
    Path(PathBuf),
    Pasted(Image),
}

impl Attachments {
    pub fn new(cache: Entity<Cache>) -> Self {
        Self {
            cache,
            media: Vec::new(),
            uploading: 0,
            error: None,
        }
    }

    /// The attachments to send, or `None` without any.
    pub fn media(&self) -> Option<Vec<MediaAttachment>> {
        (!self.media.is_empty()).then(|| self.media.clone())
    }

    pub fn is_uploading(&self) -> bool {
        self.uploading > 0
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.media.clear();
        self.error = None;
        cx.notify();
    }

    /// Ask the user for files and add them.
    pub fn pick(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = match paths.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(format!("file picker failed: {e}").into());
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| this.add_paths(paths, cx));
        })
        .detach();
    }

    /// Add the files at `paths`, such as files dropped on the composer.
    pub fn add_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.add(paths.into_iter().map(Source::Path).collect(), cx);
    }

    /// Add a pasted image.
    pub fn add_image(&mut self, image: Image, cx: &mut Context<Self>) {
        self.add(vec![Source::Pasted(image)], cx);
    }

    /// Add `sources` to the node's blob store one after another, as many as the limit
    /// leaves room for.
    fn add(&mut self, mut sources: Vec<Source>, cx: &mut Context<Self>) {
        let room = MAX_MEDIA_COUNT.saturating_sub(self.media.len() + self.uploading);
        if sources.len() > room {
            sources.truncate(room);
            self.error = Some(format!("The limit is {MAX_MEDIA_COUNT} attachments.").into());
        } else {
            self.error = None;
        }
        if sources.is_empty() {
            cx.notify();
            return;
        }
        self.uploading += sources.len();
        cx.notify();
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            for source in sources {
                let added = node
                    .call(move |state| async move {
                        match source {
                            Source::Path(path) => api::add_blob_from_file(&state, &path).await,
                            Source::Pasted(image) => add_pasted(&state, image).await,
                        }
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.uploading -= 1;
                    match added {
                        Ok(attachment) => {
                            if is_image(&attachment.mime_type) {
                                let ticket = attachment.ticket.clone();
                                this.cache
                                    .update(cx, |cache, cx| cache.load_image(ticket, None, cx));
                            }
                            this.media.push(attachment);
                        }
                        Err(e) => this.error = Some(e.to_string().into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

/// Take a paste into a composer as attachments when it holds an image and no text, or
/// copied files. Returns whether it was taken; otherwise the text is pasted.
pub fn take_paste(attachments: &Entity<Attachments>, item: &ClipboardItem, cx: &mut App) -> bool {
    if item.text().is_some() {
        return false;
    }
    for entry in item.entries() {
        match entry {
            ClipboardEntry::Image(image) => {
                let image = image.clone();
                attachments.update(cx, |attachments, cx| attachments.add_image(image, cx));
                return true;
            }
            ClipboardEntry::ExternalPaths(paths) => {
                let paths = paths.paths().to_vec();
                attachments.update(cx, |attachments, cx| attachments.add_paths(paths, cx));
                return true;
            }
            ClipboardEntry::String(_) => {}
        }
    }
    false
}

/// Add pasted image bytes to the blob store through a file named for their format, which
/// sets the attachment's name and type.
async fn add_pasted(
    state: &std::sync::Arc<proscenium_core::AppState>,
    image: Image,
) -> proscenium_core::error::CmdResult<MediaAttachment> {
    let extension = match image.format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Ico => "ico",
        _ => "png",
    };
    let other = |e: std::io::Error| AppError::Other(format!("saving the pasted image: {e}"));
    let dir = tempfile::tempdir().map_err(other)?;
    let path = dir.path().join(format!("pasted.{extension}"));
    tokio::fs::write(&path, &image.bytes).await.map_err(other)?;
    api::add_blob_from_file(state, &path).await
}

impl Render for Attachments {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.media.iter().enumerate().map(|(ix, attachment)| {
            v_flex()
                .min_w_0()
                .max_w_full()
                .gap_1()
                .child(attachment_view(attachment, &self.cache, cx))
                .child(
                    Button::new(("remove-attachment", ix))
                        .label("Remove")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if ix < this.media.len() {
                                this.media.remove(ix);
                                cx.notify();
                            }
                        })),
                )
        });
        let theme = cx.theme();
        v_flex()
            .gap_2()
            .when(!self.media.is_empty(), |this| {
                this.child(h_flex().flex_wrap().gap_2().children(items))
            })
            .when(self.uploading > 0, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Uploading..."),
                )
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_node::{TestNode, png_file, wait_until};
    use gpui_kit::{AppContext, TestAppContext};

    #[gpui_kit::test]
    fn attachments_stop_at_the_limit(cx: &mut TestAppContext) {
        let _node = TestNode::start(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = png_file(dir.path());
        let attachments = cx.new(|cx| Attachments::new(cx.new(|_| Cache::new())));
        attachments.update(cx, |attachments, cx| {
            attachments.add_paths(vec![path.clone(); MAX_MEDIA_COUNT + 1], cx)
        });
        assert!(attachments.read_with(cx, |a, _| a.is_uploading()));
        wait_until(cx, |cx| attachments.read_with(cx, |a, _| !a.is_uploading()));
        attachments.read_with(cx, |attachments, _| {
            assert_eq!(attachments.media.len(), MAX_MEDIA_COUNT);
            assert!(attachments.error.is_some());
        });
        attachments.update(cx, |attachments, cx| {
            attachments.add_paths(vec![path.clone()], cx)
        });
        attachments.read_with(cx, |attachments, _| {
            assert!(!attachments.is_uploading());
            assert_eq!(attachments.media.len(), MAX_MEDIA_COUNT);
        });
    }
}
