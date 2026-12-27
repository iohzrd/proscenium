use crate::app::{open_lightbox, open_profile, open_thread, post_deleted};
use crate::bridge::Node;
use crate::cache::{Cache, LinkCopy, Media, PostAction};
use crate::clock::{date_time_tooltip, time_ago};
use crate::lightbox::save_attachment;
use crate::pictures::{Fit, preview_box};
use crate::scale::ScaledAvatar;
use crate::translate::tr;
use crate::util::{
    AUTO_FETCH_MAX_BYTES, body_markdown, format_size, is_image, mention_link_pubkey, preview,
};
use gpui_kit::assets;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PromptLevel, SharedString, StatefulInteractiveElement, Styled, TestSupportExt,
    Window, div, hsla, img, prelude::*, px, rems, size,
};
use node::api;
use protocol::{BlobHash, Id, MediaAttachment, Post, Poster, Pubkey, short_id};
use std::rc::Rc;

/// Characters of a replied-to post shown above the reply.
const REPLY_PREVIEW_CHARS: usize = 100;

/// Characters of a quoted post shown under the quote.
const QUOTE_PREVIEW_CHARS: usize = 200;

pub fn avatar(cache: &Cache, pubkey: &Pubkey) -> Avatar {
    let avatar = Avatar::new().name(cache.display_name(pubkey));
    match cache.avatar(pubkey) {
        Some(image) => avatar.src(image),
        None => avatar,
    }
}

/// The avatar and name of `pubkey`, which open their profile when clicked.
pub fn author(id: impl Into<ElementId>, pubkey: &Pubkey, cache: &Cache) -> impl IntoElement {
    let target = pubkey.clone();
    h_flex()
        .id(id)
        .test_support()
        .gap_2()
        .items_center()
        .min_w_0()
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            open_profile(target.clone(), cx)
        })
        .child(avatar(cache, pubkey).scaled(Size::Small).flex_shrink_0())
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(cache.display_name(pubkey)),
        )
}

/// Selectable post or message text, keyed by `id`. Mentions show the mentioned user's
/// name as a link to their profile; web links open in the browser.
pub fn body(id: impl Into<ElementId>, text: &str, cache: &Cache) -> TextView {
    let markdown = body_markdown(text, |pubkey| cache.display_name(pubkey).to_string());
    TextView::markdown(id, markdown)
        .selectable(true)
        .on_link_click(|url, _, _, cx| {
            // Not a press on the post around the text, which opens its thread.
            cx.stop_propagation();
            if let Some(pubkey) = mention_link_pubkey(url) {
                open_profile(pubkey, cx);
            } else if url.starts_with("https://") || url.starts_with("http://") {
                cx.open_url(url);
            }
        })
}

pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Handlers of the card actions that open a composer. Without a Reply handler the card
/// shows only the number of replies, and without a Quote handler no Quote action.
pub struct CardActions {
    pub reply: Option<ClickHandler>,
    pub quote: Option<ClickHandler>,
}

/// Whether `post` only reposts another post: it quotes one and adds nothing.
pub fn is_repost(post: &Post) -> bool {
    post.quote_of.is_some() && post.content.is_empty() && post.media.is_empty()
}

/// The line above a repost: who reposted the post below it.
fn reposted_by(author: &Pubkey, others: &[Pubkey], cache: &Cache) -> SharedString {
    let name = cache.display_name(author);
    match others {
        [] => tr!("{name} reposted", name = name),
        [other] => tr!(
            "{name} and {other} reposted",
            name = name,
            other = cache.display_name(other)
        ),
        others => tr!(
            "{name} and {count} others reposted",
            name = name,
            count = others.len()
        ),
    }
}

/// The flex shrink factor of the key in a post's header. Taffy shrinks items in proportion
/// to factor times width, so in a narrow header the name shrinks by under 0.001 px until
/// the key is 0 px wide, and is not truncated before then.
const SHORT_ID_SHRINK: f32 = 1e6;

/// A post in a list. A repost shows the post it reposts once that is loaded, and a quote
/// shows the quoted post below its own text. With `reply_context`, a reply starts with the
/// post it replies to. A repost also names `also_reposted`, who reposted the same post.
/// Element ids name `post`, the list entry.
pub fn post_card(
    post: &Post,
    also_reposted: &[Pubkey],
    cache: &Entity<Cache>,
    actions: CardActions,
    reply_context: bool,
    show_author: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let data = cache.read(cx);
    let repost = is_repost(post);
    let quoted = post.quote_of.as_ref().and_then(|id| data.post(id));
    let shown = match quoted {
        Some(quoted) if repost => quoted,
        _ => post,
    };

    // A post reposted from someone else names its author even where authors are left out.
    let header = h_flex()
        .gap_2()
        .items_center()
        .when(show_author || shown.author != post.author, |header| {
            header
                .child(author(
                    SharedString::from(format!("author-{}", post.id)),
                    &shown.author,
                    data,
                ))
                .child(
                    div()
                        .id(SharedString::from(format!("short-id-{}", post.id)))
                        .test_support()
                        .min_w_0()
                        .flex_shrink(SHORT_ID_SHRINK)
                        .truncate()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} -", short_id(&shown.author))),
                )
        })
        .child({
            let id = shown.id.clone();
            div()
                .id(SharedString::from(format!("time-{}", post.id)))
                .test_support()
                .flex_none()
                .text_sm()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|style| style.underline())
                .tooltip(date_time_tooltip(shown.timestamp))
                .child(time_ago(shown.timestamp, cx))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    open_thread(id.clone(), cx)
                })
        });

    let mut card = v_flex()
        .w_full()
        .gap_2()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(theme.border);
    if repost {
        let line = if quoted.is_some() {
            reposted_by(&post.author, also_reposted, data)
        } else {
            match &post.quote_of_author {
                Some(author) => tr!("Reposted {name}", name = data.display_name(author)),
                None => tr!("Reposted a post"),
            }
        };
        card = card.child(
            div()
                .id(SharedString::from(format!("reposted-{}", post.id)))
                .test_support()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(line),
        );
    }
    card = card.child(header);
    if data.engagement(&shown.id).is_some_and(|e| e.deleted) {
        card = card.child(
            div()
                .id(SharedString::from(format!("deleted-{}", post.id)))
                .test_support()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(tr!("Deleted by its author")),
        );
    }
    if repost && post.quote_of.as_ref().is_some_and(|id| data.is_missing(id)) {
        card = card.child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(tr!("Reposted post unavailable")),
        );
    }
    if let Some(parent) = shown.reply_to.as_ref().filter(|_| reply_context) {
        card = card.child(reply_context_line(&post.id, parent, data, cx));
    }
    if !shown.content.is_empty() {
        card = card.child(
            div()
                .id(SharedString::from(format!("text-{}", post.id)))
                .test_support()
                .child(body(
                    SharedString::from(format!("post-{}", post.id)),
                    &shown.content,
                    data,
                )),
        );
    }
    if !shown.media.is_empty() {
        card = card.child(
            h_flex()
                .flex_wrap()
                .gap_2()
                // A press on the attachments, which have their own buttons, is not one
                // on the post.
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation()
                })
                .children(
                    shown
                        .media
                        .iter()
                        .map(|attachment| attachment_view(attachment, cache, cx)),
                ),
        );
    }
    if let Some(quoted) = quoted.filter(|_| !repost) {
        card = card.child(quoted_post(&post.id, quoted, data, cx));
    } else if let Some(id) = post
        .quote_of
        .as_ref()
        .filter(|id| !repost && data.is_missing(id))
    {
        card = card.child(
            div()
                .id(SharedString::from(format!("quoted-{}", post.id)))
                .test_support()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .text_sm()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .child(tr!("Quoted post unavailable"))
                .on_click({
                    let id = id.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        open_thread(id.clone(), cx)
                    }
                }),
        );
    }
    // A tap anywhere else on the post opens it with its replies; a press that moved,
    // selecting text or scrolling the list, does not.
    let open = shown.id.clone();
    card.id(SharedString::from(format!("card-{}", post.id)))
        .hover(|card| card.bg(theme.secondary.opacity(0.4)))
        .on_click(move |event, _, cx| {
            if let ClickEvent::Mouse(click) = event {
                let moved = click.up.position - click.down.position;
                if moved.x.abs() > px(8.) || moved.y.abs() > px(8.) {
                    return;
                }
                // A press outside a post's open menu only closes it.
                if cx.try_global::<MenuClosedAt>().and_then(|at| at.0) == Some(click.down.position)
                {
                    cx.set_global(MenuClosedAt(None));
                    return;
                }
            }
            open_thread(open.clone(), cx)
        })
        .children(post_actions(post, shown, cache, actions, cx))
        .test_support()
}

/// Delete the user's post `id` once the user confirms, or with `kept` remove from this
/// device another user's post that was kept after its author deleted it. A failure is
/// shown under the post.
fn delete(id: Id, kept: bool, cache: Entity<Cache>, window: &mut Window, cx: &mut App) {
    let cancel = tr!("Cancel");
    let answer = if kept {
        let remove = tr!("Remove");
        window.prompt(
            PromptLevel::Warning,
            &tr!("Remove this post from this device?"),
            Some(&tr!("Its author deleted it. This cannot be undone.")),
            &[remove.as_ref(), cancel.as_ref()],
            cx,
        )
    } else {
        let delete = tr!("Delete");
        // A device may keep a deleted post (`api::set_keep_deleted_posts`).
        window.prompt(
            PromptLevel::Warning,
            &tr!("Delete this post?"),
            Some(&tr!(
                "Other devices that have it are asked to delete it too, but one may keep \
                 its copy. This cannot be undone."
            )),
            &[delete.as_ref(), cancel.as_ref()],
            cx,
        )
    };
    let node = Node::global(cx);
    cx.spawn(async move |cx| {
        if answer.await != Ok(0) {
            return;
        }
        let target = id.clone();
        let result = node
            .call(move |state| async move {
                if kept {
                    api::remove_deleted_post(&state, target).await
                } else {
                    api::delete_post(&state, target).await
                }
            })
            .await;
        cx.update(|cx| match result {
            Ok(()) => post_deleted(id, cx),
            Err(e) => cache.update(cx, |cache, cx| {
                let failed = if kept {
                    tr!("Removing failed: {error}", error = e)
                } else {
                    tr!("Deleting failed: {error}", error = e)
                };
                cache.set_error(&id, failed, cx)
            }),
        });
    })
    .detach();
}

/// The post that the list entry `card` replies to, `parent`: its author and the start of
/// its text once loaded. Clicking it opens the parent's thread.
fn reply_context_line(card: &Id, parent: &Id, cache: &Cache, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let line = match cache.post(parent) {
        Some(parent) if parent.content.is_empty() => {
            tr!(
                "In reply to {name}",
                name = cache.display_name(&parent.author)
            )
        }
        Some(parent) => tr!(
            "In reply to {name}: {text}",
            name = cache.display_name(&parent.author),
            text = preview(&parent.content, REPLY_PREVIEW_CHARS)
        ),
        None => tr!("In reply to a post"),
    };
    let parent = parent.clone();
    div()
        .id(SharedString::from(format!("context-{card}")))
        .test_support()
        .min_w_0()
        .truncate()
        .px_2()
        .py_1()
        .border_l_2()
        .border_color(theme.border)
        .text_sm()
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(|style| style.text_color(theme.foreground))
        .child(line)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            open_thread(parent.clone(), cx)
        })
}

/// The post quoted by the list entry `card`: its author and the start of its text.
fn quoted_post(card: &Id, post: &Post, cache: &Cache, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let id = post.id.clone();
    v_flex()
        .id(SharedString::from(format!("quoted-{card}")))
        .test_support()
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            open_thread(id.clone(), cx)
        })
        .gap_1()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(avatar(cache, &post.author).scaled(Size::XSmall))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(cache.display_name(&post.author)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("quoted-time-{card}")))
                        .test_support()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .tooltip(date_time_tooltip(post.timestamp))
                        .child(time_ago(post.timestamp, cx)),
                ),
        )
        .child(div().text_sm().map(|text| {
            if post.content.is_empty() {
                text.text_color(theme.muted_foreground)
                    .child(tr!("[no text]"))
            } else {
                text.child(preview(&post.content, QUOTE_PREVIEW_CHARS))
            }
        }))
}

/// The actions of `post`, once its counts are loaded: Reply with the number of replies,
/// Repost, Like and Bookmark as icons, each showing the opposite of the current state when
/// pressed (Like or Unlike), and a menu of the rest: Quote, Copy link, Report (on the
/// posts of others while `Cache::can_report`), and Delete for the list entry `entry` if it
/// is the user's own. Reply and Quote run `composing`; Copy link copies the address of the
/// post's page on a discovery server that shows it, or else the link that opens the post
/// in the app, and says so beside the menu for a while. A post kept after its author
/// deleted it has only the number of replies, Bookmark and Remove: nobody else has it to
/// like, answer, repost or open.
fn post_actions(
    entry: &Post,
    post: &Post,
    cache: &Entity<Cache>,
    composing: CardActions,
    cx: &App,
) -> Option<impl IntoElement> {
    let theme = cx.theme();
    let data = cache.read(cx);
    let engagement = data.engagement(&post.id)?;
    let counts = &engagement.counts;
    let deleted = engagement.deleted;
    let card = &entry.id;
    let (muted, foreground) = (theme.muted_foreground, theme.foreground);
    let hover = theme.secondary_hover;
    // An icon with its count, as large as a finger needs; `active` colors a state the
    // user set (liked, reposted, bookmarked).
    let button = move |id: String,
                       icon: assets::IconName,
                       count: u32,
                       active: Option<gpui_kit::Hsla>,
                       tip: SharedString| {
        h_flex()
            .id(SharedString::from(id))
            .test_support()
            .min_h(rems(2.25))
            .min_w(rems(2.25))
            .px_2()
            .gap_1()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .text_color(active.unwrap_or(muted))
            .hover(move |this| this.bg(hover).text_color(active.unwrap_or(foreground)))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(Icon::new(icon).size_4())
            .when(count > 0, |this| {
                this.child(div().text_sm().child(count.to_string()))
            })
    };
    let action = |action: PostAction, icon, count, active: bool, tip: SharedString| {
        let name = match action {
            PostAction::Like => "like",
            PostAction::Repost => "repost",
            PostAction::Bookmark => "bookmark",
        };
        let (cache, id, author) = (cache.clone(), post.id.clone(), post.author.clone());
        button(
            format!("{name}-{card}"),
            icon,
            count,
            active.then_some(theme.primary),
            tip,
        )
        .on_click(move |_, _, cx| {
            cache.update(cx, |cache, cx| cache.act(&id, &author, action, cx));
        })
    };
    let reply = match composing.reply.filter(|_| !deleted) {
        Some(reply) => button(
            format!("reply-{card}"),
            assets::IconName::MessageCircle,
            counts.replies,
            None,
            tr!("Reply"),
        )
        .on_click(reply)
        .into_any_element(),
        // The number of replies, which cannot be answered here.
        None => h_flex()
            .id(SharedString::from(format!("replies-{card}")))
            .test_support()
            .min_h(rems(2.25))
            .px_2()
            .gap_1()
            .items_center()
            .when(counts.replies == 0, |this| this.invisible())
            .child(Icon::new(assets::IconName::MessageCircle).size_4())
            .child(div().text_sm().child(counts.replies.to_string()))
            .into_any_element(),
    };
    let menu = more_menu(entry, post, cache, composing.quote, deleted, cx);
    let copied = data.link_copy(&post.id).map(|state| match state {
        LinkCopy::Looking => tr!("Copying..."),
        LinkCopy::Web => tr!("Link copied"),
        LinkCopy::App => tr!("App link copied"),
    });
    let row = h_flex()
        .ml(rems(-0.5))
        .gap_1()
        .items_center()
        .text_color(muted)
        // A press on the actions is not one on the post, which opens its thread.
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .when(data.is_acting(&post.id), |row| row.opacity(0.5))
        .child(reply)
        .when(!deleted, |row| {
            row.child(action(
                PostAction::Repost,
                assets::IconName::Repeat2,
                counts.reposts,
                counts.reposted_by_me,
                if counts.reposted_by_me {
                    tr!("Undo repost")
                } else {
                    tr!("Repost")
                },
            ))
            .child(action(
                PostAction::Like,
                assets::IconName::Heart,
                counts.likes,
                counts.liked_by_me,
                if counts.liked_by_me {
                    tr!("Unlike")
                } else {
                    tr!("Like")
                },
            ))
        })
        .child(action(
            PostAction::Bookmark,
            if engagement.bookmarked {
                assets::IconName::BookmarkCheck
            } else {
                assets::IconName::Bookmark
            },
            0,
            engagement.bookmarked,
            if engagement.bookmarked {
                tr!("Remove bookmark")
            } else {
                tr!("Bookmark")
            },
        ))
        .child(div().flex_1())
        .when_some(copied, |row, copied| {
            row.child(
                div()
                    .id(SharedString::from(format!("link-copied-{card}")))
                    .test_support()
                    .text_xs()
                    .text_color(theme.primary)
                    .child(copied),
            )
        })
        .children(menu);
    Some(
        v_flex()
            .child(row)
            .when_some(engagement.error.clone(), |this, error| {
                this.child(div().text_xs().text_color(theme.danger).child(error))
            }),
    )
}

/// Where the pointer was when a post's menu last closed. A press outside the menu closes
/// it as the press starts, and the post under the press then takes it for a tap.
#[derive(Default)]
struct MenuClosedAt(Option<gpui_kit::Point<gpui_kit::Pixels>>);

impl gpui_kit::Global for MenuClosedAt {}

/// The menu of a post's other actions: Quote and Copy link, Report on the posts of others
/// while `Cache::can_report`, Remove for a post kept after its author deleted it, and
/// Delete for the list entry `entry` if it is the user's own. `None` without any.
fn more_menu(
    entry: &Post,
    post: &Post,
    cache: &Entity<Cache>,
    quote: Option<ClickHandler>,
    deleted: bool,
    cx: &App,
) -> Option<impl IntoElement> {
    type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
    let card = entry.id.clone();
    let own = Node::global(cx).pubkey().clone();
    let mut items: Vec<(&'static str, assets::IconName, SharedString, bool, Handler)> = Vec::new();
    if let Some(quote) = quote.filter(|_| !deleted) {
        items.push((
            "quote",
            assets::IconName::Quote,
            tr!("Quote"),
            false,
            Rc::from(quote),
        ));
    }
    if !deleted {
        let (id, author, cache) = (post.id.clone(), post.author.clone(), cache.clone());
        items.push((
            "link",
            assets::IconName::Link,
            tr!("Copy link"),
            false,
            Rc::new(move |_, _, cx| {
                cache.update(cx, |cache, cx| cache.copy_link(&id, &author, cx));
            }),
        ));
    }
    if !deleted && cache.read(cx).can_report() && post.author != own {
        let (id, author, cache) = (post.id.clone(), post.author.clone(), cache.clone());
        items.push((
            "report",
            assets::IconName::Flag,
            tr!("Report"),
            true,
            Rc::new(move |_, window, cx| {
                crate::report::open(
                    author.clone(),
                    Some(id.clone()),
                    cache.clone(),
                    |_| {},
                    window,
                    cx,
                )
            }),
        ));
    }
    if deleted {
        let (id, cache) = (post.id.clone(), cache.clone());
        items.push((
            "remove",
            assets::IconName::Trash,
            tr!("Remove"),
            true,
            Rc::new(move |_, window, cx| delete(id.clone(), true, cache.clone(), window, cx)),
        ));
    }
    if entry.author == own {
        let (id, cache) = (entry.id.clone(), cache.clone());
        items.push((
            "delete",
            assets::IconName::Trash,
            tr!("Delete"),
            true,
            Rc::new(move |_, window, cx| delete(id.clone(), false, cache.clone(), window, cx)),
        ));
    }
    if items.is_empty() {
        return None;
    }
    Some(
        Popover::new(SharedString::from(format!("more-menu-{card}")))
            .anchor(gpui_kit::Anchor::TopRight)
            .on_open_change(|open, window, cx| {
                let at = (!open).then(|| window.mouse_position());
                cx.set_global(MenuClosedAt(at));
            })
            .trigger(
                Button::new(SharedString::from(format!("more-{card}")))
                    .icon(IconName::Ellipsis)
                    .ghost()
                    .tooltip(tr!("More")),
            )
            .content(move |_, _, cx| {
                let theme = cx.theme();
                let popover = cx.entity();
                v_flex().min_w(rems(11.25)).children(items.iter().map(
                    |(name, icon, label, danger, handler)| {
                        let (handler, popover) = (handler.clone(), popover.clone());
                        h_flex()
                            .id(SharedString::from(format!("{name}-{card}")))
                            .test_support()
                            .min_h(rems(2.5))
                            .px_3()
                            .gap_3()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_sm()
                            .when(*danger, |this| this.text_color(theme.danger))
                            .hover(|this| this.bg(theme.secondary_hover))
                            .child(Icon::new(*icon).size_4())
                            .child(label.clone())
                            .on_click(move |event, window, cx| {
                                popover.update(cx, |state, cx| state.dismiss(window, cx));
                                handler(event, window, cx);
                            })
                    },
                ))
            }),
    )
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
    let playable = ["video/", "audio/"]
        .iter()
        .any(|kind| attachment.mime_type.starts_with(kind));
    let (player, play_link, media_status) = if playable {
        media_parts(attachment, cache, cx)
    } else {
        (None, None, None)
    };
    let poster = attachment
        .poster
        .as_ref()
        .and_then(|poster| poster_view(attachment, poster, cache, cx));
    let status = if image {
        match cache.read(cx).media(&attachment.ticket) {
            Some(Media::Ready(natural)) => {
                let size = preview_box(*natural, cx);
                let muted = theme.muted;
                let (fallback_cache, hash, ticket) = (
                    cache.clone(),
                    attachment.hash.clone(),
                    attachment.ticket.clone(),
                );
                let picture = cache
                    .read(cx)
                    .picture(&attachment.ticket, Fit::Preview)
                    .map(|source| {
                        img(source)
                            .size_full()
                            .rounded_md()
                            .with_loading(move || {
                                div().size_full().rounded_md().bg(muted).into_any_element()
                            })
                            .with_fallback(move || {
                                v_flex()
                                    .size_full()
                                    .gap_2()
                                    .items_center()
                                    .justify_center()
                                    .text_sm()
                                    .child(tr!("Could not show the image"))
                                    .child(redownload_button(
                                        &hash,
                                        &ticket,
                                        fallback_cache.clone(),
                                    ))
                                    .into_any_element()
                            })
                    });
                // The box narrows with its container and keeps the image's aspect ratio.
                // Directly inside a shrink-to-fit parent, such as a chat bubble, the parent
                // takes the box's height at `size.width` and ends up too tall; inside this
                // wrapper it takes the height at the box's final width.
                return h_flex()
                    .min_w_0()
                    .max_w_full()
                    .child(
                        div()
                            .id(SharedString::from(format!("image-{}", attachment.hash)))
                            .test_support()
                            .cursor_pointer()
                            .on_click({
                                let attachment = attachment.clone();
                                move |_, _, cx| open_lightbox(attachment.clone(), cx)
                            })
                            .w(size.width)
                            .max_w_full()
                            .aspect_ratio(natural.width as f32 / natural.height as f32)
                            .children(picture),
                    )
                    .into_any_element();
            }
            Some(Media::Loading) => Some(tr!("Loading image...")),
            Some(Media::Failed(error)) => Some(error.clone()),
            // Not asked for yet: it loads by itself unless it is large or the user's
            // setting holds it, and then waits for Load.
            None if attachment.size <= AUTO_FETCH_MAX_BYTES
                && !cache.read(cx).is_held(&attachment.ticket) =>
            {
                Some(tr!("Loading image..."))
            }
            None => None,
        }
    } else {
        media_status
    };

    // A picture that failed to load is downloaded again from its provider; one not
    // loaded yet, above the automatic limit, is loaded when asked.
    let load_button = match (image, cache.read(cx).media(&attachment.ticket)) {
        (false, _) | (true, Some(Media::Loading | Media::Ready(..))) => None,
        (true, Some(Media::Failed(_))) => Some(
            redownload_button(&attachment.hash, &attachment.ticket, cache.clone())
                .into_any_element(),
        ),
        (true, None) => {
            let cache = cache.clone();
            let ticket = attachment.ticket.clone();
            Some(
                Button::new(SharedString::from(format!("load-{}", attachment.hash)))
                    .label(tr!("Load"))
                    .small()
                    .outline()
                    .on_click(move |_, _, cx| {
                        cache.update(cx, |cache, cx| cache.load_image(ticket.clone(), None, cx));
                    })
                    .into_any_element(),
            )
        }
    };

    v_flex()
        .id(SharedString::from(format!(
            "attachment-{}",
            attachment.hash
        )))
        .test_support()
        .min_w_0()
        .max_w_full()
        .gap_1()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .children(poster)
        .children(player)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(attachment.filename.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format_size(attachment.size)),
                )
                .children(load_button)
                .children(play_link)
                .child({
                    let attachment = attachment.clone();
                    div()
                        .id(SharedString::from(format!("save-{}", attachment.hash)))
                        .test_support()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.link)
                        .cursor_pointer()
                        .child(tr!("Save as"))
                        .on_click(move |_, window, cx| save_attachment(&attachment, window, cx))
                }),
        )
        .children(status.map(|status| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(status)
        }))
        .into_any_element()
}

/// The poster of a video until its player shows the video: the picture, or a box of its
/// shape while it loads, under a play mark. A click plays the video. `None` once the video
/// shows, or when the poster cannot be loaded.
fn poster_view(
    attachment: &MediaAttachment,
    poster: &Poster,
    cache: &Entity<Cache>,
    cx: &App,
) -> Option<AnyElement> {
    #[cfg(not(target_os = "ios"))]
    let player = cache.read(cx).player(&attachment.ticket);
    #[cfg(not(target_os = "ios"))]
    if player.is_some_and(|player| !player.read(cx).loading()) {
        return None;
    }
    let picture = match cache.read(cx).media(&poster.ticket) {
        Some(Media::Failed(_)) => return None,
        Some(Media::Ready(_)) => cache.read(cx).picture(&poster.ticket, Fit::Preview),
        Some(Media::Loading) | None => None,
    };
    let shown = preview_box(size(poster.width, poster.height), cx);
    let mark = div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .p_3()
                .rounded_full()
                .bg(hsla(0., 0., 0., 0.55))
                .text_color(gpui_kit::white())
                .child(Icon::new(assets::IconName::Play).size(rems(1.5))),
        );
    let picture = div()
        .id(SharedString::from(format!("poster-{}", attachment.hash)))
        .test_support()
        .relative()
        .w(shown.width)
        .max_w_full()
        .aspect_ratio(poster.width as f32 / poster.height as f32)
        .rounded_md()
        .overflow_hidden()
        .bg(gpui_kit::black())
        .children(picture.map(|source| img(source).size_full()))
        .child(mark);
    #[cfg(not(target_os = "ios"))]
    let picture = if player.is_none() {
        let (attachment, cache) = (attachment.clone(), cache.clone());
        picture.cursor_pointer().on_click(move |_, window, cx| {
            let attachment = attachment.clone();
            cache.update(cx, |cache, cx| cache.play_media(attachment, window, cx));
        })
    } else {
        picture
    };
    // As with a picture, the wrapper keeps a shrink-to-fit parent from taking the box's
    // height at `shown.width`.
    Some(
        h_flex()
            .min_w_0()
            .max_w_full()
            .child(picture)
            .into_any_element(),
    )
}

/// Downloads the picture `ticket` again from its provider, without the local copy.
fn redownload_button(hash: &BlobHash, ticket: &str, cache: Entity<Cache>) -> Button {
    let ticket = ticket.to_string();
    Button::new(SharedString::from(format!("redownload-{hash}")))
        .label(tr!("Re-download"))
        .small()
        .outline()
        .on_click(move |_, _, cx| {
            cache.update(cx, |cache, cx| cache.redownload_image(ticket.clone(), cx));
        })
}

/// The player of a video or audio attachment and its Re-download link once started, the
/// Play link before that, and a status line.
#[cfg(not(target_os = "ios"))]
fn media_parts(
    attachment: &MediaAttachment,
    cache: &Entity<Cache>,
    cx: &App,
) -> (Option<AnyElement>, Option<AnyElement>, Option<SharedString>) {
    if let Some(player) = cache.read(cx).player(&attachment.ticket) {
        let (attachment, cache) = (attachment.clone(), cache.clone());
        let redownload = div()
            .id(SharedString::from(format!(
                "redownload-{}",
                attachment.hash
            )))
            .test_support()
            .flex_shrink_0()
            .text_xs()
            .text_color(cx.theme().link)
            .cursor_pointer()
            .child(tr!("Re-download"))
            .on_click(move |_, window, cx| {
                let attachment = attachment.clone();
                cache.update(cx, |cache, cx| {
                    cache.redownload_media(attachment, window, cx)
                });
            });
        return (
            Some(player.clone().into_any_element()),
            Some(redownload.into_any_element()),
            None,
        );
    }
    let (attachment, cache) = (attachment.clone(), cache.clone());
    let link = div()
        .id(SharedString::from(format!("play-{}", attachment.hash)))
        .test_support()
        .flex_shrink_0()
        .text_xs()
        .text_color(cx.theme().link)
        .cursor_pointer()
        .child(tr!("Play"))
        .on_click(move |_, window, cx| {
            let attachment = attachment.clone();
            cache.update(cx, |cache, cx| cache.play_media(attachment, window, cx));
        });
    (None, Some(link.into_any_element()), None)
}

#[cfg(target_os = "ios")]
fn media_parts(
    _attachment: &MediaAttachment,
    _cache: &Entity<Cache>,
    _cx: &App,
) -> (Option<AnyElement>, Option<AnyElement>, Option<SharedString>) {
    let status = tr!("This client plays video and audio on desktop and Android only");
    (None, None, Some(status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::body_markdown;
    use gpui_kit::component::bubble::Bubble;
    use gpui_kit::component::message::MessageAlignment;
    use gpui_kit::component::text::TextViewState;
    use gpui_kit::component::{h_flex, v_flex};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Bounds, Context, Pixels, Point, Render, Size, TestAppContext, Window,
        WindowBounds, WindowOptions, point, px, size,
    };
    use protocol::MediaAttachment;
    use protocol::test_util::*;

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
    fn a_repost_names_who_reposted(cx: &mut TestAppContext) {
        use protocol::test_util::pk;
        let cache = cx.new(Cache::new);
        cache.read_with(cx, |cache, _| {
            let names = |others: &[Pubkey]| reposted_by(&pk("a"), others, cache).to_string();
            let name = |key: &str| cache.display_name(&pk(key));
            assert_eq!(names(&[]), format!("{} reposted", name("a")));
            assert_eq!(
                names(&[pk("b")]),
                format!("{} and {} reposted", name("a"), name("b"))
            );
            assert_eq!(
                names(&[pk("b"), pk("c")]),
                format!("{} and 2 others reposted", name("a"))
            );
        });
    }

    #[gpui_kit::test]
    fn dragging_over_a_body_selects_text_that_copies(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let opening = cx.update(|cx| {
            let cache = cx.new(Cache::new);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(600.), px(200.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Body { cache }))
        });
        let window = crate::opened(opening, cx).0;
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

    struct Attachment {
        cache: Entity<Cache>,
        attachment: MediaAttachment,
        width: Pixels,
    }

    impl Render for Attachment {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = || attachment_view(&self.attachment, &self.cache, cx);
            v_flex()
                .w(self.width)
                .child(h_flex().id("row").test_support().flex_wrap().child(view()))
                .child(
                    div().id("bubble").test_support().child(
                        Bubble::new()
                            .alignment(MessageAlignment::Start)
                            .child(view()),
                    ),
                )
        }
    }

    /// The size of the element `id` inside `scope` (`row` or `bubble`), or of `scope` itself,
    /// when `attachment_view` draws `attachment` in a column `width` wide in a wrapping row
    /// and in a chat bubble, with ticket `t` loaded as a 900x600 image.
    fn attachment_size_in(
        attachment: MediaAttachment,
        scope: &'static str,
        id: Option<&str>,
        width: Pixels,
        cx: &mut TestAppContext,
    ) -> Size<Pixels> {
        let opening = cx.update(|cx| {
            let cache = cx.new(|cx| {
                let mut cache = Cache::new(cx);
                cache.insert_media("t".into(), Media::Ready(size(900, 600)));
                cache
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(800.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |_, cx| {
                cx.new(|_| Attachment {
                    cache,
                    attachment,
                    width,
                })
            })
        });
        let window = crate::opened(opening, cx).0;
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            match id {
                Some(id) => {
                    let id = SharedString::from(id.to_string());
                    window.within(scope).find(id).bounds().size
                }
                None => window.find(scope).bounds().size,
            }
        })
        .unwrap()
    }

    fn attachment(mime_type: &str, filename: &str) -> MediaAttachment {
        MediaAttachment {
            hash: BlobHash::default(),
            ticket: "t".into(),
            mime_type: mime_type.into(),
            filename: filename.into(),
            size: 1,
            poster: None,
        }
    }

    /// A picture that failed to load offers Re-download, which fetches it from the node in
    /// its ticket and shows it.
    #[gpui_kit::test]
    fn a_failed_picture_is_downloaded_again_from_its_provider(cx: &mut TestAppContext) {
        use crate::test_node::{TestNode, wait_until};
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.introduce(&peer);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("green.png");
        image::RgbImage::from_pixel(300, 200, image::Rgb([0, 200, 0]))
            .save(&path)
            .unwrap();
        let attachment =
            peer.run(move |state| async move { api::add_blob_from_file(&state, &path).await });
        let (hash, ticket) = (attachment.hash.clone(), attachment.ticket.clone());
        let cache = cx.new(|cx| {
            let mut cache = Cache::new(cx);
            cache.insert_media(ticket.clone(), Media::Failed("timed out".into()));
            cache
        });
        let opening = cx.update(|cx| {
            let cache = cache.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Attachment {
                    cache,
                    attachment,
                    width: px(600.),
                })
            })
        });
        let window = crate::opened(opening, cx).0;
        cx.run_until_parked();
        // The view draws the attachment in a row and in a bubble; this looks in the row.
        let shows = |id: &str, cx: &mut TestAppContext| {
            let id = SharedString::from(id.to_string());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.within("row").try_find(id).is_some()
            })
            .expect("test window")
        };
        let redownload = format!("redownload-{hash}");
        assert!(shows(&redownload, cx));
        assert!(!shows(&format!("load-{hash}"), cx));

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window
                .within("row")
                .click(SharedString::from(redownload.clone()), cx)
        })
        .expect("test window");
        wait_until(cx, |cx| {
            cache.read_with(cx, |cache, _| {
                matches!(cache.media(&ticket), Some(Media::Ready(natural)) if *natural == size(300, 200))
            })
        });
        assert!(shows(&format!("image-{hash}"), cx));
        assert!(!shows(&redownload, cx));
    }

    #[gpui_kit::test]
    fn images_fit_480_by_360_and_shrink_with_a_narrow_column(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let image = || attachment("image/png", "landscape.png");
        assert_eq!(
            attachment_size_in(
                image(),
                "row",
                Some(&format!("image-{}", BlobHash::default())),
                px(700.),
                cx
            ),
            size(px(480.), px(320.))
        );
        let narrow = attachment_size_in(
            image(),
            "row",
            Some(&format!("image-{}", BlobHash::default())),
            px(200.),
            cx,
        );
        assert_eq!(narrow.width, px(200.));
        assert!(
            (narrow.height.as_f32() - 200. / 1.5).abs() < 1.,
            "{narrow:?}"
        );
    }

    #[gpui_kit::test]
    fn a_chat_bubble_is_as_tall_as_its_narrowed_image(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let image = || attachment("image/png", "landscape.png");
        let image_size = attachment_size_in(
            image(),
            "bubble",
            Some(&format!("image-{}", BlobHash::default())),
            px(300.),
            cx,
        );
        let bubble = attachment_size_in(image(), "bubble", None, px(300.), cx);
        assert!(
            bubble.height < image_size.height + px(40.),
            "{bubble:?} around {image_size:?}"
        );
    }

    #[gpui_kit::test]
    fn a_file_box_stays_within_a_narrow_column(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let video = attachment("video/mp4", &format!("{}.mp4", "long-name-".repeat(8)));
        let size = attachment_size_in(
            video,
            "row",
            Some(&format!("attachment-{}", BlobHash::default())),
            px(150.),
            cx,
        );
        assert!(size.width <= px(150.), "{size:?}");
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
        let pk = pk("bea");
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

    /// A post card `width` wide by an author with a stored name, posted 13 minutes ago.
    struct Card {
        cache: Entity<Cache>,
        post: Post,
        width: Pixels,
    }

    impl Render for Card {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let actions = CardActions {
                reply: None,
                quote: None,
            };
            div()
                .id("card")
                .test_support()
                .w(self.width)
                .child(post_card(
                    &self.post,
                    &[],
                    &self.cache,
                    actions,
                    false,
                    true,
                    cx,
                ))
        }
    }

    /// When the header is narrower than the author, key and time, the key is truncated
    /// and the name and time keep their widths.
    #[gpui_kit::test]
    fn a_narrow_header_truncates_the_key_before_the_name(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let author = pk("author");
        let opening = cx.update(|cx| {
            let cache = cx.new(|cx| {
                let mut cache = Cache::new(cx);
                let profile = protocol::Profile {
                    display_name: "Bea Demo".into(),
                    bio: String::new(),
                    avatar_hash: None,
                    avatar_ticket: None,
                    visibility: Default::default(),
                    updated_at: 0,
                    signature: Signature::default(),
                };
                cache.insert_profile(author.clone(), profile, cx);
                cache
            });
            let post = Post {
                id: id("p"),
                author: author.clone(),
                content: "Post".into(),
                timestamp: protocol::now_millis() - 13 * 60_000,
                media: Vec::new(),
                reply_to: None,
                reply_to_author: None,
                quote_of: None,
                quote_of_author: None,
                signature: Signature::default(),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(400.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| {
                cx.new(|_| Card {
                    cache,
                    post,
                    width: px(800.),
                })
            })
        });
        let (window, view) = crate::opened(opening, cx);
        let measure = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let p = id("p");
                [
                    "card".to_string(),
                    format!("author-{p}"),
                    format!("short-id-{p}"),
                    format!("time-{p}"),
                ]
                .map(|id| window.find(SharedString::from(id)).bounds())
            })
            .expect("test window")
        };
        let [card, name, key, time] = measure(cx);
        assert!(
            time.right() < card.right() - px(100.),
            "{time:?} in {card:?}"
        );

        // A card narrower than its header's width by half the key's width.
        let padding = name.left() - card.left();
        let width = time.right() - card.left() + padding - key.size.width / 2.;
        view.update(cx, |view, cx| {
            view.width = width;
            cx.notify();
        });
        let [_, narrow_name, narrow_key, narrow_time] = measure(cx);
        assert_eq!(narrow_name.size.width, name.size.width, "{narrow_name:?}");
        assert!(
            (narrow_time.size.width - time.size.width).abs() < px(0.5),
            "{narrow_time:?}, wide {time:?}"
        );
        assert!(
            narrow_key.size.width < key.size.width * 0.6,
            "{narrow_key:?}, wide {key:?}"
        );
    }
}
