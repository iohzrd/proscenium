use crate::cache::Cache;
use crate::composer::{Composer, ComposerEvent};
use crate::node::Node;
use crate::post_list::{PostList, PostListOwner, load_related};
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window,
    div,
};
use proscenium_core::api;
use proscenium_types::Post;

const PAGE_SIZE: usize = 30;
/// Most posts one refresh reads again, as in the Svelte feed.
const REFRESH_MAX: usize = 100;

/// The home feed: a composer above a virtual list of posts, newest first, that loads older
/// pages as it scrolls.
pub struct FeedView {
    posts: PostList,
    composer: Entity<Composer>,
    cache: Entity<Cache>,
    loading: bool,
    exhausted: bool,
    /// Counts reloads, so that pages requested before one are dropped.
    generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl FeedView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| Composer::new(cache.clone(), None, window, cx));
        let posts = PostList::new(cache.clone(), cx);
        let subscriptions = vec![
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.subscribe(&composer, |_, _, event: &ComposerEvent, cx| match event {
                ComposerEvent::Posted(post) => crate::app::posted((**post).clone(), cx),
                ComposerEvent::Cancelled => {}
            }),
        ];
        let mut this = Self {
            posts,
            composer,
            cache,
            loading: false,
            exhausted: false,
            generation: 0,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    /// Show the feed from its newest page again, for when posts left it: their author
    /// was unfollowed, muted or blocked.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.posts.clear();
        self.loading = false;
        self.exhausted = false;
        self.refresh(cx);
        cx.notify();
    }

    /// Read the newest posts again, as many as are shown up to `REFRESH_MAX`, and make the
    /// start of the list match them: new posts show and deleted ones leave.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let limit = self.posts.len().clamp(PAGE_SIZE, REFRESH_MAX);
        let fetch = Node::global(cx)
            .call(move |state| async move { api::get_feed(&state, Some(limit), None, None).await });
        let generation = self.generation;
        cx.spawn(async move |this, cx| match fetch.await {
            Ok(posts) => {
                let _ = this.update(cx, |this, cx| {
                    if this.generation != generation {
                        return;
                    }
                    let (added, every) = this.posts.merge_head(posts, limit);
                    if every {
                        this.exhausted = true;
                    }
                    load_related(&added, &this.cache, cx);
                    cx.notify();
                });
            }
            Err(e) => log::warn!("loading the feed: {e}"),
        })
        .detach();
    }

    /// The user reposted `target`, or undid their repost of it.
    pub fn reposts_changed(&mut self, target: &str, reposted: bool, cx: &mut Context<Self>) {
        if reposted {
            self.refresh(cx);
        } else if self.posts.drop_reposts(Node::global(cx).pubkey(), target) {
            cx.notify();
        }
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
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(posts) => {
                        this.exhausted = posts.len() < PAGE_SIZE;
                        let added = this.posts.append(posts);
                        load_related(added, &this.cache, cx);
                        cx.notify();
                    }
                    Err(e) => log::warn!("loading older posts: {e}"),
                }
            });
        })
        .detach();
    }

    pub fn add_newer(&mut self, posts: Vec<Post>, cx: &mut Context<Self>) {
        let added = self.posts.add_newer(posts);
        if !added.is_empty() {
            load_related(added, &self.cache, cx);
            cx.notify();
        }
    }
}

impl PostListOwner for FeedView {
    fn posts(&self) -> &PostList {
        &self.posts
    }

    fn posts_mut(&mut self) -> &mut PostList {
        &mut self.posts
    }

    fn near_end(&mut self, cx: &mut Context<Self>) {
        self.load_more(cx);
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
            self.posts.element(cx)
        };
        v_flex()
            .size_full()
            .child(self.composer.clone())
            .child(body)
    }
}
