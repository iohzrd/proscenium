use crate::app::{go_back, open_conversation};
use crate::cache::Cache;
use crate::node::Node;
use crate::post::{avatar, body};
use crate::post_list::{PostList, PostListOwner, load_related};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, PromptLevel, Render,
    SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*,
};
use proscenium_core::api::{self, FollowOutcome};
use proscenium_core::error::{AppError, CmdResult};
use proscenium_types::{Post, short_id};

const PAGE_SIZE: usize = 30;

pub enum ProfileEvent {
    /// Posts of this user left the home feed or came back to it: the user was unfollowed,
    /// muted, unmuted, blocked or unblocked.
    FeedChanged,
}

/// A user's profile: who they are, following them, and their posts, newest first. Posts
/// come from storage; once it runs out, the user's device is asked for theirs, once.
pub struct ProfileView {
    pubkey: String,
    own: bool,
    cache: Entity<Cache>,
    posts: PostList,
    /// Whether the user follows this profile, once known.
    following: Option<bool>,
    toggling: bool,
    /// Whether the user muted and blocked this profile, once known.
    moderation: Option<Moderation>,
    moderating: bool,
    loading: bool,
    exhausted: bool,
    /// The user's device was asked for their posts.
    synced: bool,
    syncing: bool,
    notice: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy)]
struct Moderation {
    muted: bool,
    blocked: bool,
}

impl EventEmitter<ProfileEvent> for ProfileView {}

impl ProfileView {
    pub fn new(pubkey: String, cache: Entity<Cache>, cx: &mut Context<Self>) -> Self {
        let own = pubkey == Node::global(cx).pubkey();
        cache.update(cx, |cache, cx| cache.reload_profile(pubkey.clone(), cx));
        let posts = PostList::new(cache.clone(), cx);
        let mut this = Self {
            pubkey,
            own,
            _subscriptions: vec![cx.observe(&cache, |_, _, cx| cx.notify())],
            cache,
            posts,
            following: None,
            toggling: false,
            moderation: None,
            moderating: false,
            loading: false,
            exhausted: false,
            synced: false,
            syncing: false,
            notice: None,
        };
        this.load_following(cx);
        this.load_moderation(cx);
        this.load_more(cx);
        this
    }

    pub fn pubkey(&self) -> &str {
        &self.pubkey
    }

    fn load_following(&mut self, cx: &mut Context<Self>) {
        if self.own {
            return;
        }
        let pubkey = self.pubkey.clone();
        let lookup = Node::global(cx).call(move |state| async move {
            let follows = api::get_follows(&state).await?;
            Ok(follows.iter().any(|entry| entry.pubkey == pubkey))
        });
        cx.spawn(async move |this, cx| {
            let result = lookup.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(following) => this.following = Some(following),
                    Err(e) => log::warn!("loading follows: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_moderation(&mut self, cx: &mut Context<Self>) {
        if self.own {
            return;
        }
        let pubkey = self.pubkey.clone();
        let lookup = Node::global(cx).call(move |state| async move {
            Ok(Moderation {
                muted: api::is_muted(&state, pubkey.clone()).await?,
                blocked: api::is_blocked(&state, pubkey).await?,
            })
        });
        cx.spawn(async move |this, cx| {
            let result = lookup.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(moderation) => this.moderation = Some(moderation),
                    Err(e) => log::warn!("loading mute and block state: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Mute or unmute the user. Muted users' posts are left out of the home feed.
    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let Some(moderation) = self.moderation.filter(|_| !self.moderating) else {
            return;
        };
        let (pubkey, mute) = (self.pubkey.clone(), !moderation.muted);
        let change = Node::global(cx).call(move |state| async move {
            if mute {
                api::mute_user(&state, pubkey).await
            } else {
                api::unmute_user(&state, pubkey).await
            }
        });
        self.moderate(
            change,
            Moderation {
                muted: mute,
                ..moderation
            },
            cx,
        );
    }

    /// Block or unblock the user. Blocking also unfollows them, as in the core.
    fn toggle_block(&mut self, cx: &mut Context<Self>) {
        let Some(moderation) = self.moderation.filter(|_| !self.moderating) else {
            return;
        };
        let (pubkey, block) = (self.pubkey.clone(), !moderation.blocked);
        let change = Node::global(cx).call(move |state| async move {
            if block {
                api::block_user(&state, pubkey).await
            } else {
                api::unblock_user(&state, pubkey).await
            }
        });
        self.moderate(
            change,
            Moderation {
                blocked: block,
                ..moderation
            },
            cx,
        );
    }

    /// Wait for `change`; once it succeeded, show `after` and tell the app that the feed
    /// changed.
    fn moderate(
        &mut self,
        change: impl Future<Output = CmdResult<()>> + 'static,
        after: Moderation,
        cx: &mut Context<Self>,
    ) {
        self.moderating = true;
        self.notice = None;
        cx.spawn(async move |this, cx| {
            let result = change.await;
            let _ = this.update(cx, |this, cx| {
                this.moderating = false;
                match result {
                    Ok(()) => {
                        this.moderation = Some(after);
                        if after.blocked {
                            this.following = Some(false);
                        }
                        cx.emit(ProfileEvent::FeedChanged);
                    }
                    Err(e) => this.notice = Some(format!("That failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Load the stored posts after the last one shown, or the newest when none are shown.
    /// When storage has no more, ask the user's device once.
    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.syncing || self.exhausted {
            return;
        }
        self.loading = true;
        let pubkey = self.pubkey.clone();
        let (before, before_id) = self
            .posts
            .last()
            .map(|p| (p.timestamp, p.id.clone()))
            .unzip();
        let fetch = Node::global(cx).call(move |state| async move {
            api::get_user_posts(&state, pubkey, Some(PAGE_SIZE), before, before_id, None).await
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(posts) => {
                        let full = posts.len() >= PAGE_SIZE;
                        let added = this.posts.append(posts);
                        load_related(added, &this.cache, cx);
                        if !full {
                            if this.own || this.synced {
                                this.exhausted = true;
                            } else {
                                this.sync(cx);
                            }
                        }
                    }
                    Err(e) => this.notice = Some(format!("Loading posts failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask the user's device for their posts, then show the ones it stored.
    fn sync(&mut self, cx: &mut Context<Self>) {
        self.synced = true;
        self.syncing = true;
        let pubkey = self.pubkey.clone();
        let sync = Node::global(cx)
            .call(move |state| async move { api::sync_posts(&state, pubkey).await });
        cx.spawn(async move |this, cx| {
            let result = sync.await;
            let _ = this.update(cx, |this, cx| {
                this.syncing = false;
                match result {
                    Ok(result) if !result.posts.is_empty() => {
                        this.refresh(cx);
                        this.load_more(cx);
                    }
                    Ok(_) => this.exhausted = true,
                    Err(e) => {
                        log::info!("syncing posts of {}: {e}", short_id(&this.pubkey));
                        this.exhausted = true;
                        this.notice = Some("This user's device could not be reached.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Add the newest stored posts that are not shown yet above the others.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let pubkey = self.pubkey.clone();
        let who = short_id(&pubkey).to_string();
        let fetch = Node::global(cx).call(move |state| async move {
            api::get_user_posts(&state, pubkey, Some(PAGE_SIZE), None, None, None).await
        });
        cx.spawn(async move |this, cx| match fetch.await {
            Ok(posts) => {
                let _ = this.update(cx, |this, cx| {
                    let added = this.posts.add_newer(posts);
                    if !added.is_empty() {
                        load_related(added, &this.cache, cx);
                        cx.notify();
                    }
                });
            }
            Err(e) => log::warn!("loading posts of {who}: {e}"),
        })
        .detach();
    }

    /// The user reposted `target`, or undid their repost of it.
    pub fn reposts_changed(&mut self, target: &str, reposted: bool, cx: &mut Context<Self>) {
        if !self.own {
            return;
        }
        if reposted {
            self.refresh(cx);
        } else if self.posts.drop_reposts(&self.pubkey, target) {
            cx.notify();
        }
    }

    fn toggle_follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.toggling {
            return;
        }
        match self.following {
            Some(true) => self.unfollow(window, cx),
            Some(false) => self.follow(cx),
            None => {}
        }
    }

    /// Follow the user through a device of theirs that the node knows.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.toggling = true;
        self.notice = None;
        let pubkey = self.pubkey.clone();
        let follow = Node::global(cx).call(move |state| async move {
            let node_ids = api::get_peer_node_ids(&state, pubkey.clone()).await?;
            let Some(node_id) = node_ids.into_iter().next() else {
                return Err(AppError::Other("no device of this user is known".into()));
            };
            api::follow_user(&state, node_id, Some(pubkey)).await
        });
        cx.spawn(async move |this, cx| {
            let result = follow.await;
            let _ = this.update(cx, |this, cx| {
                this.toggling = false;
                match result {
                    Ok(FollowOutcome::Followed) => {
                        this.following = Some(true);
                        let pubkey = this.pubkey.clone();
                        this.cache
                            .update(cx, |cache, cx| cache.reload_profile(pubkey, cx));
                    }
                    Ok(FollowOutcome::Pending) => {
                        this.following = Some(true);
                        this.notice = Some(
                            "Follow request sent. Their posts appear once they approve it.".into(),
                        );
                    }
                    Ok(FollowOutcome::Denied) => {
                        this.notice = Some("Follow request denied".into());
                    }
                    Err(e) => this.notice = Some(format!("Following failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Unfollow the user once the user confirms.
    fn unfollow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggling = true;
        self.notice = None;
        let answer = window.prompt(
            PromptLevel::Warning,
            "Unfollow this user?",
            Some("Their posts will be deleted from your device."),
            &["Unfollow", "Cancel"],
            cx,
        );
        let pubkey = self.pubkey.clone();
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    this.toggling = false;
                    cx.notify();
                });
                return;
            }
            let Ok(unfollow) = this.update(cx, |_, cx| {
                Node::global(cx)
                    .call(move |state| async move { api::unfollow_user(&state, pubkey).await })
            }) else {
                return;
            };
            let result = unfollow.await;
            let _ = this.update(cx, |this, cx| {
                this.toggling = false;
                match result {
                    Ok(()) => {
                        this.following = Some(false);
                        // Unfollowing deleted the user's posts from storage.
                        this.posts.clear();
                        this.exhausted = false;
                        this.load_more(cx);
                        cx.emit(ProfileEvent::FeedChanged);
                    }
                    Err(e) => this.notice = Some(format!("Unfollowing failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl PostListOwner for ProfileView {
    fn posts(&self) -> &PostList {
        &self.posts
    }

    fn posts_mut(&mut self) -> &mut PostList {
        &mut self.posts
    }

    fn near_end(&mut self, cx: &mut Context<Self>) {
        self.load_more(cx);
    }

    /// A reply or quote by the user belongs on the user's own profile only.
    fn posted(&mut self, _: Post, cx: &mut Context<Self>) {
        if self.own {
            self.refresh(cx);
        }
    }
}

impl Render for ProfileView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let bio = cache
            .profile(&self.pubkey)
            .map(|profile| profile.bio.trim())
            .filter(|bio| !bio.is_empty());
        let actions = (!self.own).then(|| {
            let following = self.following == Some(true);
            let blocked = self.moderation.is_some_and(|m| m.blocked);
            let follow = Button::new("follow")
                .label(if following { "Unfollow" } else { "Follow" })
                .small()
                .disabled(self.following.is_none() || self.toggling || blocked)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_follow(window, cx)));
            let pubkey = self.pubkey.clone();
            h_flex()
                .gap_2()
                .flex_shrink_0()
                .child(
                    Button::new("profile-message")
                        .label("Message")
                        .outline()
                        .small()
                        .on_click(move |_, _, cx| open_conversation(pubkey.clone(), cx)),
                )
                .child(if following {
                    follow.outline()
                } else {
                    follow.primary()
                })
        });
        let moderation = (!self.own).then(|| {
            let disabled = self.moderation.is_none() || self.moderating;
            let muted = self.moderation.is_some_and(|m| m.muted);
            let blocked = self.moderation.is_some_and(|m| m.blocked);
            h_flex()
                .gap_2()
                .child(
                    Button::new("mute")
                        .label(if muted { "Unmute" } else { "Mute" })
                        .ghost()
                        .xsmall()
                        .disabled(disabled)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                )
                .child(
                    Button::new("block")
                        .label(if blocked { "Unblock" } else { "Block" })
                        .ghost()
                        .xsmall()
                        .disabled(disabled)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_block(cx))),
                )
        });
        let header = v_flex()
            .gap_3()
            .p_4()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Button::new("profile-back")
                            .label("Back")
                            .ghost()
                            .small()
                            .on_click(|_, _, cx| go_back(cx)),
                    )
                    .child(avatar(cache, &self.pubkey).large().flex_shrink_0())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id("profile-name")
                                    .test_support()
                                    .text_lg()
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(cache.display_name(&self.pubkey)),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(short_id(&self.pubkey).to_string()),
                            ),
                    )
                    .children(actions),
            )
            .when_some(bio, |this, bio| this.child(body("profile-bio", bio, cache)))
            .children(moderation)
            .when_some(self.notice.clone(), |this, notice| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(notice),
                )
            });
        let posts = if self.posts.is_empty() {
            div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(if self.loading || self.syncing {
                    "Loading posts..."
                } else {
                    "No posts yet."
                })
                .into_any_element()
        } else {
            self.posts.element(cx)
        };
        v_flex().size_full().child(header).child(posts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AnyWindowHandle, AppContext, Bounds, Point, TestAppContext, WindowBounds, WindowOptions,
        px, size,
    };

    fn open(pubkey: String, cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ProfileView>) {
        cx.update(|cx| {
            let cache = cx.new(|_| Cache::new());
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(600.), px(800.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| {
                cx.new(|cx| ProfileView::new(pubkey, cache, cx))
            })
            .expect("open test window")
        })
    }

    fn settled(view: &ProfileView) -> bool {
        !view.loading && !view.syncing
    }

    #[gpui_kit::test]
    fn the_own_profile_pages_through_stored_posts(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        node.run(|state| async move {
            api::save_my_profile(
                &state,
                "Tess".into(),
                "Testing things".into(),
                None,
                None,
                "public".into(),
            )
            .await?;
            for i in 0..PAGE_SIZE + 5 {
                api::create_post(&state, format!("post {i}"), None, None, None, None, None).await?;
            }
            Ok(())
        });
        let (window, view) = open(node.pubkey(), cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, cx| {
                settled(view)
                    && view.posts.posts().len() == PAGE_SIZE
                    && view.cache.read(cx).display_name(&view.pubkey) == "Tess"
            })
        });
        view.update(cx, |view, cx| view.load_more(cx));
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| settled(view) && view.exhausted)
        });
        view.read_with(cx, |view, cx| {
            // Posts made in the same millisecond are ordered by id, not by creation.
            let posts = view.posts.posts();
            assert!(posts.is_sorted_by(|a, b| (a.timestamp, &a.id) > (b.timestamp, &b.id)));
            let mut shown: Vec<&str> = posts.iter().map(|p| p.content.as_str()).collect();
            shown.sort_unstable();
            let made: Vec<String> = (0..PAGE_SIZE + 5).map(|i| format!("post {i}")).collect();
            let mut made: Vec<&str> = made.iter().map(String::as_str).collect();
            made.sort_unstable();
            assert_eq!(shown, made);
            // The user's own posts are all stored; their device is not asked.
            assert!(!view.synced);
            assert_eq!(view.following, None);
            let bio = view
                .cache
                .read(cx)
                .profile(&view.pubkey)
                .map(|p| p.bio.clone());
            assert_eq!(bio.as_deref(), Some("Testing things"));
        });
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .expect("render the profile");
    }

    #[gpui_kit::test]
    fn an_unknown_users_profile_asks_their_device_once_and_cannot_follow(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let _node = TestNode::start(cx);
        let other = "afeff39fe7a010b279ab9fb9c1f005e51cf47a0b30d065a4fd8246c5fed59473";
        let (_, view) = open(other.into(), cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| {
                settled(view) && view.exhausted && view.following.is_some()
            })
        });
        view.read_with(cx, |view, _| {
            assert!(view.posts.is_empty());
            assert!(view.synced);
            assert_eq!(view.following, Some(false));
            assert_eq!(
                view.notice.as_deref(),
                Some("This user's device could not be reached.")
            );
        });
        view.update(cx, |view, cx| view.follow(cx));
        wait_until(cx, |cx| view.read_with(cx, |view, _| !view.toggling));
        view.read_with(cx, |view, _| {
            assert_eq!(view.following, Some(false));
            let notice = view.notice.as_deref().unwrap_or_default();
            assert!(notice.starts_with("Following failed"), "{notice}");
        });
    }

    #[gpui_kit::test]
    fn unfollowing_muting_and_blocking_update_the_feed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let post = peer.run(|state| async move {
            api::create_post(&state, "From Bea".into(), None, None, None, None, None).await
        });
        node.befriend(&peer);
        // Fetch Bea's posts now instead of waiting for the background sync.
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        let (window, app) = app::tests::open(cx, node.take_events());
        let in_feed =
            |cx: &mut TestAppContext| app::tests::shows(window, &format!("author-{}", post.id), cx);
        wait_until(cx, |cx| in_feed(cx));

        let bea = peer.pubkey();
        cx.update(|cx| app::open_profile(bea, cx));
        cx.run_until_parked();
        let profile = app
            .read_with(cx, |app, _| app.profile())
            .expect("profile view");
        wait_until(cx, |cx| {
            profile.read_with(cx, |p, _| p.moderation.is_some())
        });
        let moderate =
            |cx: &mut TestAppContext, change: fn(&mut ProfileView, &mut Context<ProfileView>)| {
                profile.update(cx, change);
                wait_until(cx, |cx| profile.read_with(cx, |p, _| !p.moderating));
                cx.update(app::go_back);
            };

        moderate(cx, ProfileView::toggle_mute);
        wait_until(cx, |cx| !in_feed(cx));
        cx.update(|cx| app::open_profile(peer.pubkey(), cx));
        moderate(cx, ProfileView::toggle_mute);
        wait_until(cx, |cx| in_feed(cx));

        // Unfollowing deletes the user's posts once the prompt is confirmed.
        cx.update(|cx| app::open_profile(peer.pubkey(), cx));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            profile.update(cx, |p, cx| p.toggle_follow(window, cx));
        })
        .expect("app window");
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Unfollow");
        wait_until(cx, |cx| {
            profile.read_with(cx, |p, _| p.following == Some(false))
        });
        cx.update(app::go_back);
        wait_until(cx, |cx| !in_feed(cx));

        cx.update(|cx| app::open_profile(peer.pubkey(), cx));
        moderate(cx, ProfileView::toggle_block);
        profile.read_with(cx, |p, _| {
            assert!(p.moderation.is_some_and(|m| m.blocked && !m.muted));
            assert_eq!(p.following, Some(false));
        });
    }
}
