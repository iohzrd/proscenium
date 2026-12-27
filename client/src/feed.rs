use crate::align::AlignLabel;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::composer::{Composer, ComposerEvent};
use crate::haptics;
use crate::post_list::{PostList, PostListOwner, load_related};
use crate::translate::tr;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Pixels, Render,
    ScrollEvent, ScrollSource, SharedString, Styled, Subscription, Task, TestSupportExt,
    TouchPhase, Window, div, prelude::*, px, radians,
};
use node::api;
use protocol::{Id, Post};
use std::time::{Duration, Instant};

const PAGE_SIZE: usize = 30;
/// Most posts one refresh reads again.
const REFRESH_MAX: usize = 100;
/// The feed loads older pages by itself until this many posts show: collapsed reposts can
/// leave a page too short to scroll.
const SHOWN_MIN: usize = 10;
/// How often the feed asks for a sync of every followed user while the window is active.
const AUTO_SYNC_INTERVAL: Duration = Duration::from_secs(600);
/// How long after the last sync request activating the window asks for another.
const ACTIVATION_SYNC_MIN_INTERVAL: Duration = Duration::from_secs(60);
/// Within this time of the last sync request, Refresh only reads the feed again.
const SYNC_REQUEST_MIN_INTERVAL: Duration = Duration::from_secs(10);
/// How far a pull shows past which releasing it refreshes the feed. A pull shows half the
/// distance the finger moved, up to `PULL_MAX`.
const PULL_THRESHOLD: Pixels = px(80.);
const PULL_MAX: Pixels = px(120.);

/// The home feed: a composer above a virtual list of posts, newest first, that loads older
/// pages as it scrolls.
pub struct FeedView {
    posts: PostList,
    composer: Entity<Composer>,
    cache: Entity<Cache>,
    loading: bool,
    exhausted: bool,
    /// The newest page arrived since the list was last cleared.
    loaded: bool,
    /// Why the newest page could not be read, while none arrived.
    load_error: Option<SharedString>,
    /// Counts reloads and cuts of the list, so that pages requested before one are dropped.
    generation: u64,
    syncing: bool,
    last_sync_request: Option<Instant>,
    sync_error: Option<SharedString>,
    /// How far the finger moved down since a touch pan started at the top of the list.
    pull: Option<Pixels>,
    _auto_sync: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl FeedView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| Composer::new(cache.clone(), None, window, cx));
        let posts = PostList::new(cache.clone(), cx).collapsing_reposts();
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
            loaded: false,
            load_error: None,
            generation: 0,
            syncing: false,
            last_sync_request: None,
            sync_error: None,
            pull: None,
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
        self.loaded = false;
        self.load_error = None;
        self.refresh(cx);
        cx.notify();
    }

    /// Read the newest posts again, as many as are shown up to `REFRESH_MAX`, and make the
    /// start of the list match them: new posts show and deleted ones leave. One read at
    /// a time (`PostList::start_refresh`).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(token) = self.posts.start_refresh() else {
            return;
        };
        let limit = self.posts.len().clamp(PAGE_SIZE, REFRESH_MAX);
        let fetch = Node::global(cx)
            .call(move |state| async move { api::get_feed(&state, Some(limit), None, None).await });
        let generation = self.generation;
        cx.spawn(async move |this, cx| match fetch.await {
            Ok(posts) => {
                let _ = this.update(cx, |this, cx| {
                    let end = this.posts.finish_refresh(token);
                    if end.again {
                        this.refresh(cx);
                    }
                    if this.generation != generation || !end.merge {
                        return;
                    }
                    this.loaded = true;
                    this.load_error = None;
                    let merge = this.posts.merge_head(posts, limit);
                    if merge.every {
                        this.exhausted = true;
                    } else if merge.cut {
                        // An older page requested before the cut no longer follows the
                        // list's last post.
                        this.generation += 1;
                        this.loading = false;
                        this.exhausted = false;
                    }
                    load_related(&merge.added, &this.cache, cx);
                    if this.posts.visible_len() < SHOWN_MIN {
                        this.load_more(cx);
                    }
                    cx.notify();
                });
            }
            Err(e) => {
                log::warn!("loading the feed: {e}");
                let _ = this.update(cx, |this, cx| {
                    if this.posts.finish_refresh(token).again {
                        this.refresh(cx);
                    }
                    if this.generation == generation && !this.loaded {
                        this.load_error =
                            Some(tr!("The feed could not be read: {error}", error = e));
                        cx.notify();
                    }
                });
            }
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
                    Err(e) => this.sync_error = Some(tr!("Sync failed: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Follow a touch pan over the posts: one that starts at the top of the list and moves
    /// down shows the pull indicator, and released past `PULL_THRESHOLD` it asks for a
    /// sync. The momentum that follows a release has no start, so it pulls nothing.
    fn pan(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        if event.source != ScrollSource::Touch {
            return;
        }
        let moved = event.delta.pixel_delta(px(20.)).y;
        match event.touch_phase {
            TouchPhase::Started => {
                self.pull =
                    (!self.syncing && self.posts.is_at_top() && moved >= px(0.)).then_some(moved);
            }
            TouchPhase::Moved => {
                let Some(pull) = self.pull else {
                    return;
                };
                self.pull = Some(pull + moved).filter(|pull| *pull > px(0.));
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some(pull) = self.pull.take() else {
                    return;
                };
                if event.touch_phase == TouchPhase::Ended
                    && pull_shown(pull + moved) >= PULL_THRESHOLD
                {
                    haptics::impact(cx);
                    self.request_sync(cx);
                }
            }
        }
        cx.notify();
    }

    /// The user reposted `target`, or undid their repost of it.
    pub fn reposts_changed(&mut self, target: &Id, reposted: bool, cx: &mut Context<Self>) {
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
                        let shown = this.posts.visible_len();
                        let added = this.posts.append(posts);
                        load_related(added, &this.cache, cx);
                        // Nothing to scroll to in a page of collapsed reposts.
                        let now = this.posts.visible_len();
                        if now < SHOWN_MIN || now <= shown {
                            this.load_more(cx);
                        }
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
        let body = if !self.posts.is_empty() {
            self.posts.element(cx)
        } else if let Some(error) = self.load_error.clone() {
            v_flex()
                .p_4()
                .gap_2()
                .items_start()
                .child(div().text_color(theme.danger).child(error))
                .child(
                    Button::new("retry-feed")
                        .label(tr!("Retry"))
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                )
                .into_any_element()
        } else {
            div()
                .id("feed-empty")
                .test_support()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(if self.loaded {
                    tr!("No posts yet. Write the first one, or follow someone.")
                } else {
                    tr!("Loading...")
                })
                .into_any_element()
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
                    .child(tr!("Home")),
            )
            .when_some(self.sync_error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .child(
                Button::new("open-search")
                    .label(tr!("Search"))
                    .ghost()
                    .label_at_end(Size::Small)
                    .on_click(|_, _, cx| crate::app::open_search(cx)),
            )
            .child(
                Button::new("refresh-feed")
                    .label(if self.syncing {
                        tr!("Syncing...")
                    } else {
                        tr!("Refresh")
                    })
                    .ghost()
                    .label_at_end(Size::Small)
                    .disabled(self.syncing)
                    .on_click(cx.listener(|this, _, _, cx| this.request_sync(cx))),
            );
        let pull = self.pull.map(pull_shown).filter(|shown| *shown > px(0.));
        let indicator = pull.map(|shown| {
            let ready = shown >= PULL_THRESHOLD;
            let color = if ready {
                theme.primary
            } else {
                theme.muted_foreground
            };
            h_flex()
                .id("pull-indicator")
                .test_support()
                .w_full()
                .h(shown)
                .flex_none()
                .gap_2()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .text_sm()
                .text_color(color)
                .child(
                    Icon::new(IconName::RotateCw)
                        .size_5()
                        .text_color(color)
                        .rotate(radians(f32::from(shown) * 3f32.to_radians())),
                )
                .child(if ready {
                    tr!("Release to refresh")
                } else {
                    tr!("Pull to refresh")
                })
        });
        v_flex()
            .size_full()
            .child(header)
            .child(self.composer.clone())
            .child(
                // A pan's events are dispatched to where it started, so the indicator
                // grows inside the body rather than pushing the body from under the finger.
                v_flex()
                    .id("feed-body")
                    .test_support()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .on_scroll(cx.listener(|this, event, _, cx| this.pan(event, cx)))
                    .children(indicator)
                    .child(body),
            )
    }
}

/// How far a pull of `moved` shows.
fn pull_shown(moved: Pixels) -> Pixels {
    (moved * 0.5).min(PULL_MAX)
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{click, open, shows};
    use crate::post_list::PostListOwner;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AnyWindowHandle, AppContext, Bounds, Pixels, PlatformInput, Point, ScrollDelta,
        SharedString, TestAppContext, TouchEvent, TouchId, TouchPhase, point, px,
    };
    use node::api;
    use std::time::Duration;

    #[gpui_kit::test]
    fn a_repost_next_to_its_post_does_not_show(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let post =
            node.run(
                |state| async move { api::create_post(&state, api::NewPost::text("Hello")).await },
            );
        let (target, author) = (post.id.clone(), post.author.clone());
        let repost =
            node.run(move |state| async move { api::repost(&state, target, author).await });
        let (window, app) = open(cx, node.take_events());
        wait_until(cx, |cx| shows(window, &format!("text-{}", post.id), cx));
        // Both are in the list, the repost first, and only the post shows.
        cx.update(|cx| {
            let feed = app.read(cx).feed().read(cx);
            assert_eq!(feed.posts().len(), 2);
            assert_eq!(feed.posts().visible_len(), 1);
            assert!(feed.posts().is_at_top());
        });
        assert!(!shows(window, &format!("reposted-{}", repost.id), cx));
        assert!(!shows(window, "scroll-top", cx));
    }

    #[gpui_kit::test]
    fn a_post_kept_after_its_deletion_is_marked_and_can_be_removed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let post = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Bea")).await
        });
        node.befriend(&peer);
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        node.run(|state| async move { api::set_keep_deleted_posts(&state, true).await });
        let (window, _app) = open(cx, node.take_events());
        let id = post.id.clone();
        let part = |name: &str| format!("{name}-{id}");
        wait_until(cx, |cx| shows(window, &part("like"), cx));
        assert!(!shows(window, &part("deleted"), cx));

        // Bea deletes the post; the next sync brings the deletion.
        let (deleted, bea) = (post.id.clone(), peer.pubkey());
        peer.run(move |state| async move { api::delete_post(&state, deleted).await });
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        // The counts and the mark are read again a moment after the feed changed.
        wait_until(cx, |cx| {
            cx.executor().advance_clock(Duration::from_secs(1));
            shows(window, &part("deleted"), cx)
        });
        assert!(shows(window, &part("text"), cx));
        assert!(shows(window, &part("bookmark"), cx));
        for gone in ["like", "reply", "repost"] {
            assert!(!shows(window, &part(gone), cx), "{gone}");
        }
        // Its menu has only Remove.
        click(window, &part("more"), cx);
        cx.run_until_parked();
        for gone in ["quote", "link", "report"] {
            assert!(!shows(window, &part(gone), cx), "{gone}");
        }

        click(window, &part("remove"), cx);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Remove");
        wait_until(cx, |cx| !shows(window, &part("text"), cx));
        let removed = post.id.clone();
        assert!(
            node.run(move |state| async move { api::get_post(&state, removed).await })
                .is_none()
        );
    }

    #[gpui_kit::test]
    fn top_returns_to_the_newest_post(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        for n in 0..20 {
            std::thread::sleep(Duration::from_millis(2));
            node.run(move |state| async move {
                api::create_post(&state, api::NewPost::text(format!("Post {n}"))).await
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

    /// Put a finger near the top of the element `id`, where a pull starts, move it down by
    /// each of `moves` in turn (negative moves go up), a frame apart, and lift it.
    fn pan(window: AnyWindowHandle, id: &str, moves: &[f32], cx: &mut TestAppContext) {
        let id = SharedString::from(id.to_string());
        let start = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                near_top(window.find(id).bounds())
            })
            .expect("app window");
        let touch = |phase, down: f32, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::Touch(TouchEvent {
                        id: TouchId(7),
                        phase,
                        position: start + point(px(0.), px(down)),
                        predicted_position: None,
                        force: None,
                    }),
                    cx,
                );
            })
            .expect("app window");
            cx.run_until_parked();
            // One frame between samples, as a finger on a 60 Hz screen.
            cx.executor().advance_clock(Duration::from_millis(16));
        };
        // Any fling of an earlier pan has stopped.
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        touch(TouchPhase::Started, 0., cx);
        let mut down = 0.;
        for moved in moves {
            down += moved;
            touch(TouchPhase::Moved, down, cx);
        }
        touch(TouchPhase::Ended, down, cx);
    }

    /// Ten pixels below the top of `bounds`, in the middle.
    fn near_top(bounds: Bounds<Pixels>) -> Point<Pixels> {
        point(bounds.center().x, bounds.top() + px(10.))
    }

    #[gpui_kit::test]
    fn pulling_down_the_top_of_the_feed_asks_for_a_sync(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let feed = app.read_with(cx, |app, _| app.feed().clone());
        cx.run_until_parked();
        let requested =
            |cx: &mut TestAppContext| feed.read_with(cx, |f, _| f.last_sync_request.is_some());

        // Half the finger's movement shows; 60 pixels show 30, short of the threshold.
        pan(window, "feed-body", &[20., 40.], cx);
        assert!(!requested(cx));
        assert!(!shows(window, "pull-indicator", cx));

        // A pan up pulls nothing.
        pan(window, "feed-body", &[-20., -100.], cx);
        assert!(!requested(cx));

        pan(window, "feed-body", &[20., 60., 60.], cx);
        assert!(!requested(cx));
        let shown = feed.read_with(cx, |feed, _| feed.pull);
        assert_eq!(shown, None, "the release ends the pull");

        pan(window, "feed-body", &[20., 60., 60., 60.], cx);
        assert!(requested(cx));
        assert!(!shows(window, "pull-indicator", cx));
    }

    #[gpui_kit::test]
    fn the_pull_indicator_follows_the_finger(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let feed = app.read_with(cx, |app, _| app.feed().clone());
        cx.run_until_parked();
        let start = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                near_top(window.find("feed-body").bounds())
            })
            .expect("app window");
        let touch = |phase, down: f32, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::Touch(TouchEvent {
                        id: TouchId(3),
                        phase,
                        position: start + point(px(0.), px(down)),
                        predicted_position: None,
                        force: None,
                    }),
                    cx,
                );
            })
            .expect("app window");
            cx.run_until_parked();
        };
        touch(TouchPhase::Started, 0., cx);
        touch(TouchPhase::Moved, 20., cx);
        touch(TouchPhase::Moved, 100., cx);
        assert!(shows(window, "pull-indicator", cx));
        let height = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("pull-indicator").bounds().size.height
            })
            .expect("app window")
        };
        assert_eq!(height(cx), px(50.));
        touch(TouchPhase::Moved, 400., cx);
        assert_eq!(height(cx), px(120.), "a pull shows at most 120 pixels");
        // Back above where it started: the pull ends, and the list scrolls instead.
        touch(TouchPhase::Moved, -20., cx);
        assert!(!shows(window, "pull-indicator", cx));
        touch(TouchPhase::Moved, 300., cx);
        assert!(!shows(window, "pull-indicator", cx));
        touch(TouchPhase::Ended, 300., cx);
        assert!(feed.read_with(cx, |feed, _| feed.last_sync_request.is_none()));
    }

    #[gpui_kit::test]
    fn a_pull_below_the_top_of_the_list_only_scrolls(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        for n in 0..20 {
            std::thread::sleep(Duration::from_millis(2));
            node.run(move |state| async move {
                api::create_post(&state, api::NewPost::text(format!("Post {n}"))).await
            });
        }
        let (window, app) = open(cx, node.take_events());
        let feed = app.read_with(cx, |app, _| app.feed().clone());
        wait_until(cx, |cx| {
            feed.read_with(cx, |feed, _| feed.posts().len() == 20)
        });
        cx.update_window(window, |_, window, cx| {
            window.scroll("posts", ScrollDelta::Pixels(point(px(0.), px(-1500.))), cx)
        })
        .expect("app window");
        cx.run_until_parked();

        pan(window, "posts", &[20., 100., 100., 100.], cx);
        assert!(feed.read_with(cx, |feed, _| feed.last_sync_request.is_none()));
        assert!(feed.read_with(cx, |feed, _| feed.pull.is_none()));
    }

    #[gpui_kit::test]
    fn a_feed_that_starts_with_a_collapsed_repost_scrolls_back_to_its_top(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let mut last = None;
        for n in 0..20 {
            std::thread::sleep(Duration::from_millis(2));
            last = Some(node.run(move |state| async move {
                api::create_post(&state, api::NewPost::text(format!("Post {n}"))).await
            }));
        }
        let last = last.expect("a post");
        std::thread::sleep(Duration::from_millis(2));
        node.run(move |state| async move { api::repost(&state, last.id, last.author).await });
        let (window, app) = open(cx, node.take_events());
        let feed = app.read_with(cx, |app, _| app.feed().clone());
        wait_until(cx, |cx| {
            feed.read_with(cx, |feed, _| feed.posts().len() == 21)
        });
        let scroll = |by: f32, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.scroll("posts", ScrollDelta::Pixels(point(px(0.), px(by))), cx)
            })
            .expect("app window");
            cx.run_until_parked();
        };
        scroll(-1500., cx);
        assert!(shows(window, "scroll-top", cx));
        assert!(!feed.read_with(cx, |feed, _| feed.posts().is_at_top()));
        scroll(5000., cx);
        assert!(feed.read_with(cx, |feed, _| feed.posts().is_at_top()));
        assert!(!shows(window, "scroll-top", cx));
        // So a pull there refreshes.
        pan(window, "feed-body", &[20., 60., 60., 60.], cx);
        assert!(feed.read_with(cx, |feed, _| feed.last_sync_request.is_some()));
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
