use crate::cache::Cache;
use crate::composer::{Composer, ComposerEvent};
use crate::node::Node;
use crate::post_list::{PostList, PostListOwner, load_related};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, Task, Window, div, prelude::*,
};
use proscenium_core::api;
use proscenium_types::Post;
use std::time::{Duration, Instant};

const PAGE_SIZE: usize = 30;
/// Most posts one refresh reads again, as in the Svelte feed.
const REFRESH_MAX: usize = 100;
/// How often the feed asks for a sync of every followed user while the window is active.
const AUTO_SYNC_INTERVAL: Duration = Duration::from_secs(600);
/// How long after the last sync request activating the window asks for another.
const ACTIVATION_SYNC_MIN_INTERVAL: Duration = Duration::from_secs(60);
/// Within this time of the last sync request, Refresh only reads the feed again.
const SYNC_REQUEST_MIN_INTERVAL: Duration = Duration::from_secs(10);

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
    syncing: bool,
    last_sync_request: Option<Instant>,
    sync_error: Option<SharedString>,
    _auto_sync: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl FeedView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| Composer::new(cache.clone(), None, window, cx));
        let posts = PostList::new(cache.clone(), cx);
        let subscriptions = vec![
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |this, window, cx| {
                let due = this
                    .last_sync_request
                    .is_none_or(|at| at.elapsed() >= ACTIVATION_SYNC_MIN_INTERVAL);
                if window.is_window_active() && due {
                    this.request_sync(cx);
                }
            }),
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
            syncing: false,
            last_sync_request: None,
            sync_error: None,
            _auto_sync: cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTO_SYNC_INTERVAL).await;
                    let synced = this.update_in(cx, |this, window, cx| {
                        if window.is_window_active() {
                            this.request_sync(cx);
                        }
                    });
                    if synced.is_err() {
                        break;
                    }
                }
            }),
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

    /// Ask the node to sync every followed user, then read the feed again; posts stored
    /// later arrive with feed updates. Soon after the last request, only read the feed.
    pub fn request_sync(&mut self, cx: &mut Context<Self>) {
        if self.syncing {
            return;
        }
        if self
            .last_sync_request
            .is_some_and(|at| at.elapsed() < SYNC_REQUEST_MIN_INTERVAL)
        {
            self.refresh(cx);
            return;
        }
        self.syncing = true;
        self.last_sync_request = Some(Instant::now());
        self.sync_error = None;
        let sync = Node::global(cx).call(|state| async move { api::sync_all_peers(&state).await });
        cx.spawn(async move |this, cx| {
            let result = sync.await;
            let _ = this.update(cx, |this, cx| {
                this.syncing = false;
                match result {
                    Ok(()) => this.refresh(cx),
                    Err(e) => this.sync_error = Some(format!("Sync failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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
        let header = h_flex()
            .gap_3()
            .px_4()
            .py_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Home"),
            )
            .when_some(self.sync_error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .child(
                Button::new("refresh-feed")
                    .label(if self.syncing {
                        "Syncing..."
                    } else {
                        "Refresh"
                    })
                    .ghost()
                    .small()
                    .disabled(self.syncing)
                    .on_click(cx.listener(|this, _, _, cx| this.request_sync(cx))),
            );
        v_flex()
            .size_full()
            .child(header)
            .child(self.composer.clone())
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{click, open, shows};
    use crate::post_list::PostListOwner;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, ScrollDelta, TestAppContext, point, px};
    use proscenium_core::api;
    use std::time::Duration;

    #[gpui_kit::test]
    fn top_returns_to_the_newest_post(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        for n in 0..20 {
            std::thread::sleep(Duration::from_millis(2));
            node.run(move |state| async move {
                api::create_post(&state, format!("Post {n}"), None, None, None, None, None).await
            });
        }
        let (window, app) = open(cx, node.take_events());
        let feed = app.read_with(cx, |app, _| app.feed().clone());
        wait_until(cx, |cx| {
            feed.read_with(cx, |feed, _| feed.posts().len() == 20)
        });
        assert!(!shows(window, "scroll-top", cx));

        cx.update_window(window, |_, window, cx| {
            window.scroll("posts", ScrollDelta::Pixels(point(px(0.), px(-1500.))), cx)
        })
        .expect("app window");
        cx.run_until_parked();
        assert!(shows(window, "scroll-top", cx));
        click(window, "scroll-top", cx);
        cx.run_until_parked();
        assert!(!shows(window, "scroll-top", cx));
        let newest = feed.read_with(cx, |feed, _| feed.posts().posts()[0].id.clone());
        assert!(shows(window, &format!("author-{newest}"), cx));
    }

    #[gpui_kit::test]
    fn refresh_asks_for_a_sync_at_most_every_ten_seconds(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let (_window, app) = open(cx, node.take_events());
        let feed = app.read_with(cx, |app, _| app.feed().clone());
        cx.run_until_parked();
        let requested = |cx: &mut TestAppContext| feed.read_with(cx, |f, _| f.last_sync_request);

        feed.update(cx, |feed, cx| feed.request_sync(cx));
        assert!(feed.read_with(cx, |feed, _| feed.syncing));
        let first = requested(cx).expect("a sync was requested");
        wait_until(cx, |cx| feed.read_with(cx, |feed, _| !feed.syncing));
        assert_eq!(feed.read_with(cx, |feed, _| feed.sync_error.clone()), None);

        feed.update(cx, |feed, cx| feed.request_sync(cx));
        assert!(!feed.read_with(cx, |feed, _| feed.syncing));
        assert_eq!(requested(cx), Some(first));
    }
}
