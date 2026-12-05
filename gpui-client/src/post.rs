use crate::cache::{Cache, Media};
use crate::util::{AUTO_FETCH_MAX_BYTES, body_markdown, fit, format_size, is_image, relative_time};
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::Button;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Div, ElementId, Entity, FontWeight, IntoElement, ParentElement, SharedString,
    Styled, div, img, px, size,
};
use proscenium_types::{MediaAttachment, Post, short_id};

pub fn avatar(cache: &Cache, pubkey: &str) -> Avatar {
    let avatar = Avatar::new().name(cache.display_name(pubkey));
    match cache.avatar(pubkey) {
        Some(image) => avatar.src(image),
        None => avatar,
    }
}

/// Selectable post or message text, keyed by `id`. Mentions show the mentioned user's
/// name as a link; web links open in the browser.
pub fn body(id: impl Into<ElementId>, text: &str, cache: &Cache) -> TextView {
    let markdown = body_markdown(text, |pubkey| cache.display_name(pubkey).to_string());
    TextView::markdown(id, markdown)
        .selectable(true)
        .on_link_click(|url, _, _, cx| {
            if url.starts_with("https://") || url.starts_with("http://") {
                cx.open_url(url);
            }
        })
}

pub fn post_card(post: &Post, cache: &Entity<Cache>, cx: &App) -> Div {
    let theme = cx.theme();
    let data = cache.read(cx);
    let repost = post.quote_of.is_some() && post.content.is_empty() && post.media.is_empty();

    let header = h_flex()
        .gap_2()
        .items_center()
        .child(avatar(data, &post.author).small())
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(data.display_name(&post.author)),
        )
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "{} - {}",
                    short_id(&post.author),
                    relative_time(post.timestamp)
                )),
        );

    let mut card = v_flex()
        .w_full()
        .gap_2()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(theme.border)
        .child(header);
    if let Some(author) = &post.reply_to_author {
        card = card.child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!("Replying to {}", data.display_name(author))),
        );
    }
    if repost {
        let original = post
            .quote_of_author
            .as_deref()
            .map_or_else(|| SharedString::from("a post"), |a| data.display_name(a));
        card = card.child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!("Reposted {original}")),
        );
    }
    if !post.content.is_empty() {
        card = card.child(body(
            SharedString::from(format!("post-{}", post.id)),
            &post.content,
            data,
        ));
    }
    if !post.media.is_empty() {
        card = card.child(
            h_flex().flex_wrap().gap_2().children(
                post.media
                    .iter()
                    .map(|attachment| attachment_view(attachment, cache, cx)),
            ),
        );
    }
    card
}

/// An attachment: the image when it is loaded, otherwise a row naming the file with a
/// button to load it where that is possible.
pub fn attachment_view(
    attachment: &MediaAttachment,
    cache: &Entity<Cache>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let image = is_image(&attachment.mime_type);
    let status = if image {
        match cache.read(cx).media(&attachment.ticket) {
            Some(Media::Ready(image, natural)) => {
                let size = fit(*natural, size(px(480.), px(360.)));
                return img(image.clone())
                    .w(size.width)
                    .h(size.height)
                    .rounded_md()
                    .into_any_element();
            }
            Some(Media::Loading) => Some("Loading image...".into()),
            Some(Media::Failed(error)) => Some(error.clone()),
            None if attachment.size <= AUTO_FETCH_MAX_BYTES => Some("Loading image...".into()),
            None => None,
        }
    } else if attachment.mime_type.starts_with("video/") {
        Some(SharedString::from(
            "Video: this test client has no video player",
        ))
    } else {
        None
    };

    let loadable = image
        && !matches!(
            cache.read(cx).media(&attachment.ticket),
            Some(Media::Loading | Media::Ready(..))
        );
    let load_button = loadable.then(|| {
        let cache = cache.clone();
        let ticket = attachment.ticket.clone();
        Button::new(SharedString::from(format!("load-{}", attachment.hash)))
            .label("Load")
            .small()
            .outline()
            .on_click(move |_, _, cx| {
                cache.update(cx, |cache, cx| cache.load_image(ticket.clone(), None, cx));
            })
    });

    v_flex()
        .gap_1()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().text_sm().child(attachment.filename.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format_size(attachment.size)),
                )
                .children(load_button),
        )
        .children(status.map(|status| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(status)
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::body_markdown;
    use gpui_kit::component::text::TextViewState;
    use gpui_kit::test::{TestSupportExt, TestWindowExt};
    use gpui_kit::{
        AppContext, Bounds, Context, InteractiveElement, Point, Render, TestAppContext, Window,
        WindowBounds, WindowOptions, point, size,
    };

    struct Body {
        cache: Entity<Cache>,
    }

    impl Render for Body {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .p_4()
                .child(div().id("body").test_support().w(px(400.)).child(body(
                    "post-1",
                    "Select me *please*",
                    self.cache.read(cx),
                )))
        }
    }

    #[gpui_kit::test]
    fn dragging_over_a_body_selects_text_that_copies(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.update(|cx| {
            let cache = cx.new(|_| Cache::new());
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(600.), px(200.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Body { cache }))
                .expect("open test window")
                .0
        });
        cx.run_until_parked();
        let bounds = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("body").bounds()
            })
            .unwrap();
        let y = bounds.center().y;
        cx.update_window(window, |_, window, cx| {
            window.drag(
                point(bounds.left() + px(1.), y),
                point(bounds.right() - px(1.), y),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        let copy = if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        };
        cx.update_window(window, |_, window, cx| window.press(copy, cx))
            .unwrap();
        cx.run_until_parked();
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("Select me *please*"));
    }

    /// The text a `TextView` of `body_markdown(text)` renders, as plain copy yields it.
    fn rendered(text: &str, cx: &mut TestAppContext) -> String {
        let markdown = body_markdown(text, |_| "Bea".into());
        let state = cx.new(|cx| TextViewState::markdown(&markdown, cx));
        cx.run_until_parked();
        state.read_with(cx, |state, _| state.rendered_text().as_str().to_string())
    }

    #[gpui_kit::test]
    fn body_markdown_renders_the_text_literally(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let pk = "ab".repeat(32);
        let mention = format!("hi @{pk}, see https://example.com/a_b.");
        let cases = [
            ("# not a heading", "# not a heading"),
            ("1. not a list", "1. not a list"),
            ("- nor this", "- nor this"),
            ("    not code", "not code"),
            ("> not a quote", "> not a quote"),
            ("*not em* _nor_ `code` **x**", "*not em* _nor_ `code` **x**"),
            ("<b>not html</b> &amp; &#42;", "<b>not html</b> &amp; &#42;"),
            ("---", "---"),
            ("===", "==="),
            (
                "[not](a link) ![nor](an image)",
                "[not](a link) ![nor](an image)",
            ),
            ("line one\nline two", "line one\nline two"),
            ("para one\n\npara two", "para one\npara two"),
            ("~~not struck~~ | a | b |", "~~not struck~~ | a | b |"),
            ("ends with a backslash \\", "ends with a backslash \\"),
            ("www.example.com and a@b.co", "www.example.com and a@b.co"),
            (
                "cafe\u{301} \u{4f60}\u{597d} \u{05e9}\u{05dc}\u{05d5}\u{05dd}",
                "cafe\u{301} \u{4f60}\u{597d} \u{05e9}\u{05dc}\u{05d5}\u{05dd}",
            ),
            (mention.as_str(), "hi @Bea, see https://example.com/a_b."),
        ];
        for (text, expected) in cases {
            assert_eq!(
                rendered(text, cx),
                format!("{expected}\n"),
                "text: {text:?}"
            );
        }
    }
}
