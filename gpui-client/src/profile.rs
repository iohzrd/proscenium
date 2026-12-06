use crate::app::{go_back, open_conversation};
use crate::cache::Cache;
use crate::node::Node;
use crate::post::{avatar, body};
use crate::post_list::{PostList, load_related};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    Context, Entity, FontWeight, IntoElement, ParentElement, PromptLevel, Render, SharedString,
    Styled, Subscription, TestSupportExt, Window, div, prelude::*,
};
use proscenium_core::api::{self, FollowOutcome};
use proscenium_core::error::AppError;
use proscenium_types::short_id;

const PAGE_SIZE: usize = 30;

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
    loading: bool,
    exhausted: bool,
    /// The user's device was asked for their posts.
    synced: bool,
    syncing: bool,
    notice: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl ProfileView {
    pub fn new(pubkey: String, cache: Entity<Cache>, cx: &mut Context<Self>) -> Self {
        let own = pubkey == Node::global(cx).pubkey();
        cache.update(cx, |cache, cx| cache.reload_profile(pubkey.clone(), cx));
        let posts = PostList::new(|this: &Self| &this.posts, Self::load_more, cx);
        let mut this = Self {
            pubkey,
            own,
            _subscriptions: vec![cx.observe(&cache, |_, _, cx| cx.notify())],
            cache,
            posts,
            following: None,
            toggling: false,
            loading: false,
            exhausted: false,
            synced: false,
            syncing: false,
            notice: None,
        };
        this.load_following(cx);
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
                    }
                    Err(e) => this.notice = Some(format!("Unfollowing failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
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
            let follow = Button::new("follow")
                .label(if following { "Unfollow" } else { "Follow" })
                .small()
                .disabled(self.following.is_none() || self.toggling)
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
            self.posts
                .element(&self.cache, |this: &Self| &this.posts, cx)
        };
        v_flex().size_full().child(header).child(posts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
