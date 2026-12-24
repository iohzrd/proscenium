use crate::bridge::Node;
use crate::cache::Cache;
use crate::post::attachment_view;
use crate::translate::tr;
use crate::util::is_image;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::{
    App, BackgroundExecutor, ClipboardEntry, ClipboardItem, Context, Entity, EventEmitter, Image,
    ImageFormat, IntoElement, ParentElement, PathPromptOptions, Render, SharedString, Styled,
    Subscription, Window, div, prelude::*,
};
use node::api;
use node::error::AppError;
use protocol::validation::MAX_MEDIA_COUNT;
use protocol::{BlobHash, MediaAttachment};
use std::path::{Path, PathBuf};

/// Files the user picked, dropped or pasted to send with a post or a message, added to the
/// node's blob store, each with a Remove button. At most `MAX_MEDIA_COUNT`.
pub struct Attachments {
    cache: Entity<Cache>,
    media: Vec<MediaAttachment>,
    /// Files being added to the blob store.
    uploading: usize,
    /// Counts `take`s: an upload started before the last one belongs to the draft taken
    /// then, and is handed over with `Late` when it finishes rather than added here.
    epoch: u64,
    error: Option<SharedString>,
    /// Discards the attachments left when the composer goes away unsent.
    _release: Subscription,
}

/// The attachments `take` handed over, and how many of theirs were still being added:
/// each of those ends in a `Late` of `epoch`.
pub struct Taken {
    pub media: Vec<MediaAttachment>,
    pub epoch: u64,
    pub uploading: usize,
}

/// A file added after the attachments it went with were taken: `attachment`, or `None`
/// when adding it failed. Whoever took them adds it to the draft they went to, or
/// discards it.
pub struct Late {
    pub epoch: u64,
    pub attachment: Option<MediaAttachment>,
}

impl EventEmitter<Late> for Attachments {}

/// A file to add: one dropped or pasted, one the user picked, or pasted image bytes.
enum Source {
    Path(PathBuf),
    Picked(PathBuf),
    Pasted(Image),
}

impl Source {
    /// The path of a picked file, whose copy is removed once it is added or left out.
    fn picked(&self) -> Option<&Path> {
        match self {
            Self::Picked(path) => Some(path),
            Self::Path(_) | Self::Pasted(_) => None,
        }
    }

    /// The path of a file.
    #[cfg(not(target_os = "ios"))]
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Path(path) | Self::Picked(path) => Some(path),
            Self::Pasted(_) => None,
        }
    }
}

/// `discard`, for attachments taken out of their `Attachments`.
pub fn discard_media(media: Vec<MediaAttachment>, cx: &mut App) {
    discard(media, cx);
}

/// Have the node remove the blobs of `media`, attachments the user added and will not send,
/// unless something stored names them (`api::discard_blobs`).
fn discard(media: Vec<MediaAttachment>, cx: &mut App) {
    let hashes: Vec<BlobHash> = media
        .into_iter()
        .flat_map(|attachment| {
            let poster = attachment.poster.map(|poster| poster.hash);
            std::iter::once(attachment.hash).chain(poster)
        })
        .collect();
    if hashes.is_empty() {
        return;
    }
    let call =
        Node::global(cx).call(|state| async move { api::discard_blobs(&state, hashes).await });
    cx.background_spawn(async move {
        if let Err(e) = call.await {
            log::warn!("discarding attachments: {e}");
        }
    })
    .detach();
}

/// Remove, on a background thread, the copy of a file the user picked, once it is added or
/// left out. On Android a picked path is a copy of the document in the app's cache
/// directory; elsewhere it is the user's own file, which stays.
pub fn remove_picked_copy(path: PathBuf, executor: &BackgroundExecutor) {
    #[cfg(target_os = "android")]
    executor
        .spawn(async move {
            if let Err(e) = gpui_mobile::android::document_picker::remove_copy(&path) {
                log::warn!("removing the copy {}: {e}", path.display());
            }
        })
        .detach();
    #[cfg(not(target_os = "android"))]
    let _ = (path, executor);
}

impl Attachments {
    pub fn new(cache: Entity<Cache>, cx: &mut Context<Self>) -> Self {
        Self {
            cache,
            media: Vec::new(),
            uploading: 0,
            epoch: 0,
            error: None,
            _release: cx.on_release(|this, cx| discard(std::mem::take(&mut this.media), cx)),
        }
    }

    /// The attachments to send, or `None` without any.
    pub fn media(&self) -> Option<Vec<MediaAttachment>> {
        (!self.media.is_empty()).then(|| self.media.clone())
    }

    pub fn is_uploading(&self) -> bool {
        self.uploading > 0
    }

    /// Leave out the attachments, which were sent.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.media.clear();
        self.error = None;
        cx.notify();
    }

    /// Show `media` again, the attachments of a message that could not be sent, unless
    /// others were added meanwhile, in which case `media` is discarded.
    pub fn restore(&mut self, media: Vec<MediaAttachment>, cx: &mut Context<Self>) {
        if self.media.is_empty() {
            self.media = media;
            cx.notify();
        } else {
            discard(media, cx);
        }
    }

    /// Leave out the attachments and hand them over, to keep with a draft. Files still
    /// being added follow with `Late`.
    pub fn take(&mut self, cx: &mut Context<Self>) -> Taken {
        let taken = Taken {
            media: std::mem::take(&mut self.media),
            epoch: self.epoch,
            uploading: self.uploading,
        };
        self.epoch += 1;
        self.uploading = 0;
        self.clear(cx);
        taken
    }

    /// Add `attachment`, a `Late` one, if the limit leaves room for it; else it is
    /// discarded.
    pub fn adopt(&mut self, attachment: MediaAttachment, cx: &mut Context<Self>) {
        if self.media.len() + self.uploading >= MAX_MEDIA_COUNT {
            discard(vec![attachment], cx);
            self.error = Some(tr!(
                "The limit is {count} attachments.",
                count = MAX_MEDIA_COUNT
            ));
        } else {
            self.show(attachment, cx);
        }
        cx.notify();
    }

    /// Show `attachment`, loading its picture.
    fn show(&mut self, attachment: MediaAttachment, cx: &mut Context<Self>) {
        if is_image(&attachment.mime_type) {
            let ticket = attachment.ticket.clone();
            self.cache
                .update(cx, |cache, cx| cache.load_image(ticket, None, cx));
        }
        self.media.push(attachment);
    }

    /// Leave out the attachments and remove them from the blob store: they will not be
    /// sent.
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        discard(std::mem::take(&mut self.media), cx);
        self.clear(cx);
    }

    /// Ask the user for files and add them.
    pub fn pick(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr!("Attach")),
        });
        cx.spawn(async move |this, cx| {
            let paths = match paths.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(tr!("file picker failed: {error}", error = e));
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.add(paths.into_iter().map(Source::Picked).collect(), cx);
            });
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
            for source in sources.drain(room..) {
                if let Some(path) = source.picked() {
                    remove_picked_copy(path.to_path_buf(), cx.background_executor());
                }
            }
            self.error = Some(tr!(
                "The limit is {count} attachments.",
                count = MAX_MEDIA_COUNT
            ));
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
        let epoch = self.epoch;
        cx.spawn(async move |this, cx| {
            for source in sources {
                let picked = source.picked().map(Path::to_path_buf);
                #[cfg(not(target_os = "ios"))]
                let path = source.path().map(Path::to_path_buf);
                let added = node
                    .call(move |state| async move {
                        match source {
                            Source::Path(path) | Source::Picked(path) => {
                                api::add_blob_from_file(&state, &path).await
                            }
                            Source::Pasted(image) => add_pasted(&state, image).await,
                        }
                    })
                    .await;
                #[cfg(not(target_os = "ios"))]
                let added = match (added, path) {
                    (Ok(attachment), Some(path)) if attachment.mime_type.starts_with("video/") => {
                        Ok(with_poster(attachment, path, &node, cx).await)
                    }
                    (added, _) => added,
                };
                if let Some(path) = picked {
                    remove_picked_copy(path, cx.background_executor());
                }
                let _ = this.update(cx, |this, cx| {
                    if this.epoch != epoch {
                        // Started for a draft taken since (another conversation opened).
                        let attachment = added
                            .inspect_err(|e| log::warn!("adding an attachment: {e}"))
                            .ok();
                        cx.emit(Late { epoch, attachment });
                        return;
                    }
                    this.uploading -= 1;
                    match added {
                        Ok(attachment) => this.show(attachment, cx),
                        Err(e) => this.error = Some(e.to_string().into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

/// `attachment` with the poster of its video at `path`, or without one when none can be
/// made: the video is sent all the same.
#[cfg(not(target_os = "ios"))]
async fn with_poster(
    mut attachment: MediaAttachment,
    path: PathBuf,
    node: &Node,
    cx: &gpui_kit::AsyncApp,
) -> MediaAttachment {
    let made = cx
        .background_spawn(async move { crate::player::poster(&path) })
        .await;
    let picture = match made {
        Ok(picture) => picture,
        Err(e) => {
            log::warn!("making the poster of {}: {e}", attachment.filename);
            return attachment;
        }
    };
    let added = node
        .call(move |state| async move {
            api::add_poster(&state, picture.jpeg, picture.width, picture.height).await
        })
        .await;
    match added {
        Ok(poster) => attachment.poster = Some(poster),
        Err(e) => log::warn!("adding the poster of {}: {e}", attachment.filename),
    }
    attachment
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
    state: &std::sync::Arc<node::AppState>,
    image: Image,
) -> node::error::CmdResult<MediaAttachment> {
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
    let other = |e: std::io::Error| {
        AppError::Other(tr!("saving the pasted image: {error}", error = e).to_string())
    };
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
                        .label(tr!("Remove"))
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if ix < this.media.len() {
                                let removed = this.media.remove(ix);
                                discard(vec![removed], cx);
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
                        .child(tr!("Uploading...")),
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
    fn a_removed_attachment_leaves_the_blob_store(cx: &mut TestAppContext) {
        let node = TestNode::start(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = png_file(dir.path());
        let attachments = cx.new(|cx| Attachments::new(cx.new(Cache::new), cx));
        attachments.update(cx, |attachments, cx| attachments.add_paths(vec![path], cx));
        wait_until(cx, |cx| {
            attachments.read_with(cx, |a, _| a.media.len() == 1)
        });
        let stored = |node: &TestNode| {
            node.run(|state| async move { api::get_media_usage(&state).await })
                .files
        };
        assert_eq!(stored(&node), 1);

        attachments.update(cx, |attachments, cx| attachments.discard(cx));
        // The next cleanup removes it, within seconds.
        wait_until(cx, |_| stored(&node) == 0);
    }

    #[gpui_kit::test]
    fn attachments_stop_at_the_limit(cx: &mut TestAppContext) {
        let _node = TestNode::start(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = png_file(dir.path());
        let attachments = cx.new(|cx| Attachments::new(cx.new(Cache::new), cx));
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
