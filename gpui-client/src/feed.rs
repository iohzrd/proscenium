use crate::cache::Cache;
use crate::composer::{Composer, ComposerEvent};
use crate::node::Node;
use crate::post::post_card;
use crate::util::{AUTO_FETCH_MAX_BYTES, is_image, mentions};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, IntoElement, ListAlignment, ListState, ParentElement, Render,
    Styled, Subscription, Window, div, list, px,
};
use proscenium_core::api;
use proscenium_types::Post;
use std::collections::HashSet;

const PAGE_SIZE: usize = 30;
/// A new page is loaded when the last visible post is this close to the end.
const LOAD_MORE_THRESHOLD: usize = 5;

/// The home feed: a composer above a virtual list of posts, newest first, that loads older
/// pages as it scrolls.
pub struct FeedView {
    posts: Vec<Post>,
    list: ListState,
    composer: Entity<Composer>,
    cache: Entity<Cache>,
    loading: bool,
    exhausted: bool,
    _subscriptions: Vec<Subscription>,
}

impl FeedView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| Composer::new(cache.clone(), window, cx));
        let list = ListState::new(0, ListAlignment::Top, px(1000.));
        let view = cx.weak_entity();
        list.set_scroll_handler(move |event, _, cx| {
            let last_visible = event.visible_range.end;
            let view = view.clone();
            // The list is borrowed while it reports a scroll; changing it has to wait.
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    if last_visible + LOAD_MORE_THRESHOLD >= this.posts.len() {
                        this.load_more(cx);
                    }
                });
            });
        });
        let subscriptions = vec![
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.subscribe(
                &composer,
                |this, _, event: &ComposerEvent, cx| match event {
                    ComposerEvent::Posted(post) => this.add_newer(vec![post.clone()], cx),
                },
            ),
        ];
        let mut this = Self {
            posts: Vec::new(),
            list,
            composer,
            cache,
            loading: false,
            exhausted: false,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    pub fn composer(&self) -> &Entity<Composer> {
        &self.composer
    }

    /// Load the newest page and add the posts that are not shown yet above the others.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx)
            .call(|state| async move { api::get_feed(&state, Some(PAGE_SIZE), None, None).await });
        cx.spawn(async move |this, cx| match fetch.await {
            Ok(posts) => {
                let _ = this.update(cx, |this, cx| {
                    if this.posts.is_empty() && posts.len() < PAGE_SIZE {
                        this.exhausted = true;
                    }
                    this.add_newer(posts, cx);
                });
            }
            Err(e) => log::warn!("loading the feed: {e}"),
        })
        .detach();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.exhausted {
            return;
        }
        let Some(last) = self.posts.last() else {
            return;
        };
        self.loading = true;
        let (before, before_id) = (last.timestamp, last.id.clone());
        let fetch = Node::global(cx).call(move |state| async move {
            api::get_feed(&state, Some(PAGE_SIZE), Some(before), Some(before_id)).await
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(posts) => {
                        this.exhausted = posts.len() < PAGE_SIZE;
                        let start = this.posts.len();
                        this.load_related(&posts, cx);
                        this.posts.extend(posts);
                        this.list.splice(start..start, this.posts.len() - start);
                        cx.notify();
                    }
                    Err(e) => log::warn!("loading older posts: {e}"),
                }
            });
        })
        .detach();
    }

    /// Insert the posts of `posts` that are newer than every shown post at the top.
    fn add_newer(&mut self, posts: Vec<Post>, cx: &mut Context<Self>) {
        let shown: HashSet<&str> = self.posts.iter().map(|p| p.id.as_str()).collect();
        let newest = self.posts.first().map(|p| (p.timestamp, p.id.clone()));
        let mut fresh: Vec<Post> = posts
            .into_iter()
            .filter(|p| !shown.contains(p.id.as_str()))
            .filter(|p| {
                newest
                    .as_ref()
                    .is_none_or(|(ts, id)| (p.timestamp, &p.id) > (*ts, id))
            })
            .collect();
        if fresh.is_empty() {
            return;
        }
        fresh.sort_by(|a, b| (b.timestamp, &b.id).cmp(&(a.timestamp, &a.id)));
        self.load_related(&fresh, cx);
        let count = fresh.len();
        self.posts.splice(0..0, fresh);
        self.list.splice(0..0, count);
        cx.notify();
    }

    /// Start loading the profiles and images the posts show.
    fn load_related(&self, posts: &[Post], cx: &mut Context<Self>) {
        let mut pubkeys = Vec::new();
        let mut images = Vec::new();
        for post in posts {
            pubkeys.push(post.author.clone());
            pubkeys.extend(post.reply_to_author.clone());
            pubkeys.extend(post.quote_of_author.clone());
            pubkeys.extend(mentions(&post.content).iter().map(|m| m.pubkey.to_string()));
            images.extend(
                post.media
                    .iter()
                    .filter(|m| is_image(&m.mime_type) && m.size <= AUTO_FETCH_MAX_BYTES)
                    .map(|m| (m.ticket.clone(), m.mime_type.clone())),
            );
        }
        self.cache.update(cx, |cache, cx| {
            cache.load_profiles(pubkeys, cx);
            for (ticket, mime_type) in images {
                cache.load_image(ticket, Some(mime_type), Some(AUTO_FETCH_MAX_BYTES), cx);
            }
        });
    }
}

impl Render for FeedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let body = if self.posts.is_empty() {
            div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child("No posts yet. Write the first one, or follow someone.")
                .into_any_element()
        } else {
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    list(
                        self.list.clone(),
                        cx.processor(|this, ix: usize, _, cx| {
                            post_card(&this.posts[ix], &this.cache, cx).into_any_element()
                        }),
                    )
                    .size_full(),
                )
                .vertical_scrollbar(&self.list)
                .into_any_element()
        };
        v_flex()
            .size_full()
            .child(self.composer.clone())
            .child(body)
    }
}
