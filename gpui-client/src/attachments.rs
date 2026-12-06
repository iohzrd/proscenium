use crate::cache::Cache;
use crate::node::Node;
use crate::post::attachment_view;
use crate::util::is_image;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::{
    Context, Entity, IntoElement, ParentElement, PathPromptOptions, Render, SharedString, Styled,
    Window, div, prelude::*,
};
use proscenium_core::api;
use proscenium_types::MediaAttachment;

/// Files the user picked to send with a post or a message, added to the node's blob
/// store, each with a Remove button.
pub struct Attachments {
    cache: Entity<Cache>,
    media: Vec<MediaAttachment>,
    error: Option<SharedString>,
}

impl Attachments {
    pub fn new(cache: Entity<Cache>) -> Self {
        Self {
            cache,
            media: Vec::new(),
            error: None,
        }
    }

    /// The attachments to send, or `None` without any.
    pub fn media(&self) -> Option<Vec<MediaAttachment>> {
        (!self.media.is_empty()).then(|| self.media.clone())
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.media.clear();
        self.error = None;
        cx.notify();
    }

    /// Ask the user for files and add each to the node's blob store.
    pub fn pick(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        let node = Node::global(cx);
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
            for path in paths {
                let added = node
                    .call(move |state| async move { api::add_blob_from_file(&state, &path).await })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    match added {
                        Ok(attachment) => {
                            if is_image(&attachment.mime_type) {
                                let ticket = attachment.ticket.clone();
                                this.cache
                                    .update(cx, |cache, cx| cache.load_image(ticket, None, cx));
                            }
                            this.media.push(attachment);
                            this.error = None;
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

impl Render for Attachments {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.media.iter().enumerate().map(|(ix, attachment)| {
            v_flex()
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
        v_flex()
            .gap_2()
            .when(!self.media.is_empty(), |this| {
                this.child(h_flex().flex_wrap().gap_2().children(items))
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
    }
}
