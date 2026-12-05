use crate::cache::{Cache, Media};
use crate::util::{AUTO_FETCH_MAX_BYTES, format_size, is_image, relative_time, resolve_mentions};
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Div, Entity, FontWeight, HighlightStyle, IntoElement, ObjectFit,
    ParentElement, SharedString, Styled, StyledImage, StyledText, div, img, px,
};
use proscenium_types::{MediaAttachment, Post, short_id};

pub fn avatar(cache: &Cache, pubkey: &str) -> Avatar {
    let avatar = Avatar::new().name(cache.display_name(pubkey));
    match cache.avatar(pubkey) {
        Some(image) => avatar.src(image),
        None => avatar,
    }
}

/// `text` with every mention replaced by the mentioned user's name and highlighted.
pub fn rich_text(text: &str, cache: &Cache, cx: &App) -> StyledText {
    let (text, ranges) = resolve_mentions(text, |pubkey| cache.display_name(pubkey).to_string());
    let style = HighlightStyle {
        color: Some(cx.theme().link),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    StyledText::new(text).with_highlights(ranges.into_iter().map(|range| (range, style)))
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
        card = card.child(div().w_full().child(rich_text(&post.content, data, cx)));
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
            Some(Media::Ready(image)) => {
                return img(image.clone())
                    .max_w(px(480.))
                    .max_h(px(360.))
                    .object_fit(ObjectFit::Contain)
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
            Some(Media::Loading | Media::Ready(_))
        );
    let load_button = loadable.then(|| {
        let cache = cache.clone();
        let ticket = attachment.ticket.clone();
        let mime_type = attachment.mime_type.clone();
        Button::new(SharedString::from(format!("load-{}", attachment.hash)))
            .label("Load")
            .small()
            .outline()
            .on_click(move |_, _, cx| {
                cache.update(cx, |cache, cx| {
                    cache.load_image(ticket.clone(), Some(mime_type.clone()), None, cx)
                });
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
