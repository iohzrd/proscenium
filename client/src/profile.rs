use crate::align::AlignLabel;
use crate::app::{go_back, open_conversation, reload_feed};
use crate::background;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::microphone;
use crate::post::{author, avatar, body};
use crate::post_list::{PostList, PostListOwner, load_related};
use crate::profile_editor::{EditorEvent, ProfileEditor};
use crate::scale::ScaledAvatar;
use crate::translate::{tr, tr_key};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Entity, FontWeight, IntoElement, ListSizingBehavior,
    ParentElement, PromptLevel, Rems, Render, SharedString, Styled, Subscription, Task,
    TestSupportExt, Window, div, prelude::*, rems, uniform_list,
};
use node::api::{self, FollowAccess, FollowOutcome};
use node::error::{AppError, CmdResult};
use protocol::{Id, Post, Profile, Pubkey, Signature, Visibility, short_id};
use std::ops::Range;
use std::time::Duration;

const PAGE_SIZE: usize = 30;
/// Most posts one refresh reads again.
const REFRESH_MAX: usize = 100;
/// The width Back, the avatar and the name keep before the header's buttons move to a line
/// of their own; the name gets what Back and the avatar leave of it.
const IDENTITY_MIN_WIDTH: Rems = rems(18.);

/// A user's profile: who they are, following them, and their posts, newest first. Posts
/// come from storage; once it runs out, the user's device is asked for theirs, once.
pub struct ProfileView {
    pubkey: Pubkey,
    own: bool,
    cache: Entity<Cache>,
    posts: PostList,
    /// Whether the user follows this profile, once known.
    following: Option<bool>,
    /// Why the posts of this followed user do not arrive, where their device said so.
    access: Option<FollowAccess>,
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
    filter: MediaFilter,
    /// Counts filter changes and cuts of the list, so that pages requested before one are
    /// dropped.
    generation: u64,
    /// Posts of this user in storage, once known.
    stored: Option<u64>,
    /// Posts of this user that their device reported, once asked.
    remote_total: Option<u64>,
    /// The user's transport node IDs.
    node_ids: Vec<Pubkey>,
    /// A node ID of the user's device from the link that opened the profile, to follow
    /// them through when the node knows none.
    transport_hint: Option<Pubkey>,
    /// The ID copied last, to show "Copied" beside it for a while.
    copied: Option<String>,
    _copied_reset: Option<Task<()>>,
    /// Whether the discovery servers are being asked for the profile's page, for Link.
    linking: bool,
    /// Whom the user follows and who follows them, as their device or a server told.
    follows: Option<SocialList>,
    followers: Option<SocialList>,
    /// The social list shown open.
    social_open: Option<SocialKind>,
    /// The form for the user's own profile, while open.
    editor: Option<(Entity<ProfileEditor>, Subscription)>,
    _subscriptions: Vec<Subscription>,
}

/// Which of a user's posts the profile lists, by their attachments.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaFilter {
    All,
    Images,
    Videos,
    Audio,
    Files,
    Text,
}

impl MediaFilter {
    const ALL: [MediaFilter; 6] = [
        MediaFilter::All,
        MediaFilter::Images,
        MediaFilter::Videos,
        MediaFilter::Audio,
        MediaFilter::Files,
        MediaFilter::Text,
    ];

    fn label(self) -> &'static str {
        match self {
            MediaFilter::All => tr_key!("All"),
            MediaFilter::Images => tr_key!("Images"),
            MediaFilter::Videos => tr_key!("Videos"),
            MediaFilter::Audio => tr_key!("Audio"),
            MediaFilter::Files => tr_key!("Files"),
            MediaFilter::Text => tr_key!("Text"),
        }
    }

    /// The `media_filter` argument of `api::get_user_posts`.
    fn arg(self) -> Option<String> {
        let arg = match self {
            MediaFilter::All => return None,
            MediaFilter::Images => "images",
            MediaFilter::Videos => "videos",
            MediaFilter::Audio => "audio",
            MediaFilter::Files => "files",
            MediaFilter::Text => "text",
        };
        Some(arg.to_string())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SocialKind {
    Follows,
    Followers,
}

impl SocialKind {
    fn key(self) -> &'static str {
        match self {
            SocialKind::Follows => "follows",
            SocialKind::Followers => "followers",
        }
    }
}

/// One of a user's social lists. A user may hide theirs.
struct SocialList {
    pubkeys: Vec<Pubkey>,
    hidden: bool,
}

#[derive(Clone, Copy)]
struct Moderation {
    muted: bool,
    blocked: bool,
}

impl ProfileView {
    pub fn new(pubkey: Pubkey, cache: Entity<Cache>, cx: &mut Context<Self>) -> Self {
        let own = pubkey == Node::global(cx).pubkey();
        cache.update(cx, |cache, cx| cache.reload_profile(pubkey.clone(), cx));
        let posts = PostList::new(cache.clone(), cx).without_authors();
        let mut this = Self {
            pubkey,
            own,
            _subscriptions: vec![cx.observe(&cache, |_, _, cx| cx.notify())],
            cache,
            posts,
            following: None,
            access: None,
            toggling: false,
            moderation: None,
            moderating: false,
            loading: false,
            exhausted: false,
            synced: false,
            syncing: false,
            notice: None,
            filter: MediaFilter::All,
            generation: 0,
            stored: None,
            remote_total: None,
            node_ids: Vec::new(),
            transport_hint: None,
            copied: None,
            _copied_reset: None,
            linking: false,
            follows: None,
            followers: None,
            social_open: None,
            editor: None,
        };
        this.load_following(cx);
        this.load_access(cx);
        this.load_moderation(cx);
        this.load_ids(cx);
        this.load_sync_status(cx);
        this.load_social(cx);
        this.load_more(cx);
        this
    }

    /// Ask for whom the user follows and who follows them, each list on its own.
    fn load_social(&mut self, cx: &mut Context<Self>) {
        if self.own {
            return;
        }
        let pubkey = self.pubkey.clone();
        let lookup = Node::global(cx).call(move |state| async move {
            let follows = api::get_remote_follows(&state, pubkey.clone())
                .await
                .map(|r| SocialList {
                    pubkeys: r.follows.into_iter().map(|e| e.pubkey).collect(),
                    hidden: r.hidden,
                });
            let followers = api::get_remote_followers(&state, pubkey)
                .await
                .map(|r| SocialList {
                    pubkeys: r.followers.into_iter().map(|e| e.pubkey).collect(),
                    hidden: r.hidden,
                });
            Ok((follows.ok(), followers.ok()))
        });
        cx.spawn(async move |this, cx| {
            let Ok((follows, followers)) = lookup.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                // The users' profiles load as their rows are drawn (`social_rows`).
                this.follows = follows;
                this.followers = followers;
                cx.notify();
            });
        })
        .detach();
    }

    /// The toggle of a social list and, when open, its users.
    fn social_list(&self, kind: SocialKind, list: &SocialList, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let open = self.social_open == Some(kind) && !list.hidden;
        let count = list.pubkeys.len();
        let label = match (kind, list.hidden) {
            (SocialKind::Follows, true) => tr!("Following (hidden)"),
            (SocialKind::Follows, false) => tr!("Following ({count})", count = count),
            (SocialKind::Followers, true) => tr!("Followers (hidden)"),
            (SocialKind::Followers, false) => tr!("Followers ({count})", count = count),
        };
        v_flex()
            .gap_1()
            .child(
                div()
                    .id(SharedString::from(format!("toggle-{}", kind.key())))
                    .test_support()
                    .text_sm()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|style| style.text_color(theme.foreground))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.social_open = (this.social_open != Some(kind)).then_some(kind);
                        cx.notify();
                    })),
            )
            .when(open, |this| {
                this.child(
                    uniform_list(
                        SharedString::from(format!("list-{}", kind.key())),
                        count,
                        cx.processor(move |this, range, _, cx| this.social_rows(kind, range, cx)),
                    )
                    .with_sizing_behavior(ListSizingBehavior::Infer)
                    .max_h(rems(12.5)),
                )
            })
            .into_any_element()
    }

    /// The rows in `range` of the open social list `kind`; their users' profiles load.
    fn social_rows(
        &self,
        kind: SocialKind,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let list = match kind {
            SocialKind::Follows => &self.follows,
            SocialKind::Followers => &self.followers,
        };
        let shown = list
            .as_ref()
            .and_then(|list| list.pubkeys.get(range.clone()))
            .unwrap_or_default();
        self.cache
            .update(cx, |cache, cx| cache.want_profiles(shown.to_vec(), cx));
        let cache = self.cache.read(cx);
        // A device can list the same user twice: rows are told apart by position.
        shown
            .iter()
            .zip(range)
            .map(|(pubkey, ix)| {
                div()
                    .pb_1()
                    .child(author(
                        SharedString::from(format!("{}-{ix}", kind.key())),
                        pubkey,
                        cache,
                    ))
                    .into_any_element()
            })
            .collect()
    }

    #[cfg(test)]
    pub fn editor(&self) -> Option<Entity<ProfileEditor>> {
        self.editor.as_ref().map(|(editor, _)| editor.clone())
    }

    /// Escape (Back) while the form is open: close it, asking first whether to discard
    /// changes. Returns whether the form was open.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((editor, _)) = &self.editor else {
            return false;
        };
        if !editor.read(cx).dirty(cx) {
            self.editor = None;
            cx.notify();
            return true;
        }
        let (discard, keep) = (tr!("Discard"), tr!("Keep editing"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Discard the changes to your profile?"),
            None,
            &[discard.as_ref(), keep.as_ref()],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    this.editor = None;
                    cx.notify();
                });
            }
        })
        .detach();
        true
    }

    /// Open the form for the user's own profile, as stored: from the cache, or read from
    /// the node while the cache does not have it yet. A blank form there would replace
    /// the stored name, avatar and visibility on Save.
    pub fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.own || self.editor.is_some() {
            return;
        }
        if let Some(stored) = self.cache.read(cx).profile(&self.pubkey).cloned() {
            return self.open_editor(stored, window, cx);
        }
        let read = Node::global(cx).call(|state| async move { api::get_my_profile(&state).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(stored) => {
                    // None: the user has not saved a profile yet.
                    let stored = stored.unwrap_or_else(|| Profile {
                        display_name: String::new(),
                        bio: String::new(),
                        avatar_hash: None,
                        avatar_ticket: None,
                        visibility: Visibility::default(),
                        updated_at: 0,
                        signature: Signature::default(),
                    });
                    this.open_editor(stored, window, cx);
                }
                Err(e) => {
                    this.notice = Some(tr!("Your profile could not be read: {error}", error = e));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_editor(&mut self, stored: Profile, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            return;
        }
        let (pubkey, cache) = (self.pubkey.clone(), self.cache.clone());
        let editor = cx.new(|cx| ProfileEditor::new(pubkey, stored, cache, window, cx));
        let events = cx.subscribe(&editor, |this, _, event: &EditorEvent, cx| {
            this.editor = None;
            if let EditorEvent::Saved = event {
                this.notice = Some(tr!("Profile saved."));
            }
            cx.notify();
        });
        self.editor = Some((editor, events));
        self.notice = None;
        cx.notify();
    }

    /// Load the user's transport node IDs: the node's own for the user's profile.
    fn load_ids(&mut self, cx: &mut Context<Self>) {
        let (pubkey, own) = (self.pubkey.clone(), self.own);
        let lookup = Node::global(cx).call(move |state| async move {
            if own {
                Ok(vec![api::get_node_id(&state).await?])
            } else {
                api::get_peer_node_ids(&state, pubkey).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = lookup.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(ids) => this.node_ids = ids,
                    Err(e) => log::warn!("loading node IDs: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Load how many of the user's posts are stored.
    fn load_sync_status(&mut self, cx: &mut Context<Self>) {
        if self.own {
            return;
        }
        let pubkey = self.pubkey.clone();
        let lookup = Node::global(cx)
            .call(move |state| async move { api::get_sync_status(&state, pubkey).await });
        cx.spawn(async move |this, cx| {
            if let Ok(status) = lookup.await {
                let _ = this.update(cx, |this, cx| {
                    this.stored = Some(status.local_count);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Copy `text` and show "Copied" beside the button `key` for two seconds.
    fn copy(&mut self, key: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(key);
        self._copied_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Copy a link to the profile: the address of its page on a discovery server that
    /// shows it (`api::web_link_to_profile`), which anyone can open, or else the
    /// `proscenium://` link with the user's first device, which the app opens.
    fn copy_link(&mut self, cx: &mut Context<Self>) {
        if self.linking {
            return;
        }
        self.linking = true;
        let app_link = protocol::links::profile_link(&self.pubkey, self.node_ids.first());
        let pubkey = self.pubkey.clone();
        let lookup = Node::global(cx)
            .call(move |state| async move { api::web_link_to_profile(&state, pubkey).await });
        cx.spawn(async move |this, cx| {
            let web = lookup.await.unwrap_or_else(|e| {
                log::warn!("looking for a profile's page: {e}");
                None
            });
            let _ = this.update(cx, |this, cx| {
                this.linking = false;
                let key = if web.is_some() { "link" } else { "app-link" };
                this.copy(key.to_string(), web.unwrap_or(app_link), cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// List only the posts that `filter` selects.
    pub fn set_filter(&mut self, filter: MediaFilter, cx: &mut Context<Self>) {
        if filter == self.filter {
            return;
        }
        self.filter = filter;
        self.generation += 1;
        self.posts.clear();
        self.loading = false;
        self.exhausted = false;
        self.load_more(cx);
        cx.notify();
    }

    pub fn pubkey(&self) -> &Pubkey {
        &self.pubkey
    }

    /// Follow the user through `node_id` when the node knows no device of theirs: the
    /// `transport` parameter of a profile link.
    pub fn set_transport_hint(&mut self, node_id: Pubkey) {
        self.transport_hint = Some(node_id);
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

    /// Read why the posts of this user do not arrive (`api::get_follow_access`).
    fn load_access(&mut self, cx: &mut Context<Self>) {
        if self.own {
            return;
        }
        let pubkey = self.pubkey.clone();
        let lookup = Node::global(cx)
            .call(move |state| async move { api::get_follow_access(&state, pubkey).await });
        cx.spawn(async move |this, cx| {
            let result = lookup.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(access) => this.access = access,
                    Err(e) => log::warn!("loading the follow state: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The node learned something about why the posts of `pubkey` do not arrive.
    pub fn access_changed(&mut self, pubkey: &Pubkey, cx: &mut Context<Self>) {
        if *pubkey == self.pubkey {
            self.load_access(cx);
        }
    }

    /// What `access` means for the user, shown while they follow this profile.
    fn access_note(access: FollowAccess) -> SharedString {
        match access {
            FollowAccess::Pending => tr!(
                "Your follow request is waiting for their approval. Their posts arrive \
                 once they approve it."
            ),
            FollowAccess::Denied => {
                tr!("They denied your follow request, so their posts do not arrive.")
            }
            FollowAccess::NotFollowedBack => {
                tr!("Their profile is Private: their posts arrive once they follow you back.")
            }
            FollowAccess::Refused => tr!("Their device does not share their posts with you."),
        }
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
    /// Call the user; the call is shown over the window once the node reports it.
    fn start_call(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        let pubkey = self.pubkey.clone();
        let node = Node::global(cx);
        let permission = node.call(|_| async { Ok(microphone::ensure_permission().await?) });
        cx.spawn(async move |this, cx| {
            let call = match permission.await {
                // The microphone is asked for while the user is on screen, before the
                // node reports the call ringing, which can take until the peer is
                // reached.
                Ok(()) => {
                    cx.update(|cx| background::set_placing(true, cx));
                    node.call(|state| async move { api::start_call(&state, pubkey).await })
                        .await
                        .map(|_| ())
                }
                Err(e) => Err(e),
            };
            if let Err(e) = call {
                let _ = this.update(cx, |this, cx| {
                    background::set_placing(false, cx);
                    this.notice = Some(tr!("Failed to start call: {error}", error = e));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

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

    /// Open the dialog that reports the user to a discovery server. If the user is blocked
    /// from it, the buttons follow.
    fn report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        crate::report::open(
            self.pubkey.clone(),
            None,
            self.cache.clone(),
            move |cx| {
                let _ = view.update(cx, |this, cx| {
                    this.following = Some(false);
                    this.load_moderation(cx);
                });
            },
            window,
            cx,
        );
    }

    /// Unblock the user, or block them once the user confirms and chose whether the
    /// user's posts stored on this device are deleted too.
    fn toggle_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(moderation) = self.moderation.filter(|_| !self.moderating) else {
            return;
        };
        if moderation.blocked {
            let pubkey = self.pubkey.clone();
            let change = Node::global(cx)
                .call(move |state| async move { api::unblock_user(&state, pubkey).await });
            self.moderate(
                change,
                Moderation {
                    blocked: false,
                    ..moderation
                },
                cx,
            );
            return;
        }
        let (block, block_and_delete, cancel) =
            (tr!("Block"), tr!("Block and delete"), tr!("Cancel"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Block this user?"),
            Some(
                tr!(
                    "Their posts are hidden, and your devices stop exchanging content with \
                     them. You can also delete from this device their posts, the media of \
                     those posts, their likes and their profile picture, and from all your \
                     devices your conversation with them."
                )
                .as_ref(),
            ),
            &[block.as_ref(), block_and_delete.as_ref(), cancel.as_ref()],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let delete_posts = match answer.await {
                Ok(0) => false,
                Ok(1) => true,
                _ => return,
            };
            let _ = this.update(cx, |this, cx| this.block(delete_posts, cx));
        })
        .detach();
    }

    /// Block the user, which also unfollows them, as in the node. With `delete_posts`,
    /// what this device stores of them is deleted too (`api::delete_blocked_user_content`).
    fn block(&mut self, delete_posts: bool, cx: &mut Context<Self>) {
        let Some(moderation) = self
            .moderation
            .filter(|moderation| !self.moderating && !moderation.blocked)
        else {
            return;
        };
        let pubkey = self.pubkey.clone();
        let change = Node::global(cx).call(move |state| async move {
            api::block_user(&state, pubkey.clone()).await?;
            if delete_posts {
                api::delete_blocked_user_content(&state, pubkey)
                    .await
                    .map_err(|e| {
                        AppError::Other(
                            tr!(
                                "the user is blocked, but their posts and messages were not deleted: {error}",
                                error = e
                            )
                            .to_string(),
                        )
                    })?;
            }
            Ok(())
        });
        self.moderate(
            change,
            Moderation {
                blocked: true,
                ..moderation
            },
            cx,
        );
    }

    /// Wait for `change`; once it succeeded, show `after` and reload the feed.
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
                        let blocked_changed =
                            this.moderation.is_none_or(|m| m.blocked != after.blocked);
                        this.moderation = Some(after);
                        if after.blocked {
                            this.following = Some(false);
                        }
                        if blocked_changed {
                            // A blocked user is shown without their avatar.
                            let pubkey = this.pubkey.clone();
                            this.cache
                                .update(cx, |cache, cx| cache.reload_profile(pubkey, cx));
                        }
                        // The feed leaves muted and blocked users out.
                        reload_feed(cx);
                    }
                    Err(e) => this.notice = Some(tr!("That failed: {error}", error = e)),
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
        let (filter, generation) = (self.filter, self.generation);
        let fetch = Node::global(cx).call(move |state| async move {
            api::get_user_posts(
                &state,
                pubkey,
                Some(PAGE_SIZE),
                before,
                before_id,
                filter.arg(),
            )
            .await
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(posts) => {
                        let full = posts.len() >= PAGE_SIZE;
                        let added = this.posts.append(posts);
                        load_related(added, &this.cache, cx);
                        if !full {
                            // The user's device is asked once, for all of their posts.
                            if this.own || this.synced || this.filter != MediaFilter::All {
                                this.exhausted = true;
                            } else {
                                this.sync(cx);
                            }
                        }
                    }
                    Err(e) => this.notice = Some(tr!("Loading posts failed: {error}", error = e)),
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
                if let Ok(result) = &result {
                    this.remote_total = result.remote_total;
                }
                match result {
                    Ok(result) if !result.posts.is_empty() => {
                        this.load_sync_status(cx);
                        this.refresh(cx);
                        this.load_more(cx);
                    }
                    Ok(_) => this.exhausted = true,
                    Err(e) => {
                        log::info!("syncing posts of {}: {e}", short_id(&this.pubkey));
                        this.exhausted = true;
                        // For a followed user the follow state says why (`access_note`).
                        this.notice = match e {
                            AppError::NotAuthorized if this.following == Some(true) => None,
                            AppError::NotAuthorized => Some(tr!(
                                "This user shares their posts with approved followers only."
                            )),
                            _ => Some(tr!("This user's device could not be reached.")),
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The user published `post`, which belongs on the user's own profile only.
    pub fn posted(&mut self, post: &Post, cx: &mut Context<Self>) {
        if post.author == self.pubkey {
            self.refresh(cx);
        }
    }

    /// Read the newest stored posts again, as many as are shown up to `REFRESH_MAX`, and
    /// make the start of the list match them: new posts show and deleted ones leave.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(token) = self.posts.start_refresh() else {
            return;
        };
        let pubkey = self.pubkey.clone();
        let who = short_id(&pubkey).to_string();
        let limit = self.posts.len().clamp(PAGE_SIZE, REFRESH_MAX);
        let (filter, generation) = (self.filter, self.generation);
        let fetch = Node::global(cx).call(move |state| async move {
            api::get_user_posts(&state, pubkey, Some(limit), None, None, filter.arg()).await
        });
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
                    let merge = this.posts.merge_head(posts, limit);
                    if merge.cut {
                        // An older page requested before the cut no longer follows the
                        // list's last post.
                        this.generation += 1;
                        this.loading = false;
                        this.exhausted = false;
                    }
                    load_related(&merge.added, &this.cache, cx);
                    cx.notify();
                });
            }
            Err(e) => {
                log::warn!("loading posts of {who}: {e}");
                let _ = this.update(cx, |this, cx| {
                    if this.posts.finish_refresh(token).again {
                        this.refresh(cx);
                    }
                });
            }
        })
        .detach();
    }

    /// The user reposted `target`, or undid their repost of it.
    pub fn reposts_changed(&mut self, target: &Id, reposted: bool, cx: &mut Context<Self>) {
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

    /// Follow the user through a device of theirs that the node knows, or else the one
    /// the link to the profile named.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.toggling = true;
        self.notice = None;
        let pubkey = self.pubkey.clone();
        let hint = self.transport_hint.clone();
        let follow = Node::global(cx).call(move |state| async move {
            let node_ids = api::get_peer_node_ids(&state, pubkey.clone()).await?;
            let Some(node_id) = node_ids.into_iter().next().or(hint) else {
                return Err(AppError::Other(
                    tr!("no device of this user is known").to_string(),
                ));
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
                        crate::app::reload_mention_users(cx);
                        let pubkey = this.pubkey.clone();
                        this.cache
                            .update(cx, |cache, cx| cache.reload_profile(pubkey, cx));
                    }
                    Ok(FollowOutcome::Pending) => {
                        // The follow state, which the node set, says that it is pending.
                        this.following = Some(true);
                        this.load_access(cx);
                    }
                    Ok(FollowOutcome::Denied) => {
                        this.notice = Some(tr!("Follow request denied"));
                    }
                    Err(e) => this.notice = Some(tr!("Following failed: {error}", error = e)),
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
        let (unfollow, cancel) = (tr!("Unfollow"), tr!("Cancel"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Unfollow this user?"),
            Some(
                tr!("Their posts and the media of those posts will be deleted from your device.")
                    .as_ref(),
            ),
            &[unfollow.as_ref(), cancel.as_ref()],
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
                        // Unfollowing deleted the user's posts from storage: what a
                        // read in flight returns is left out.
                        this.generation += 1;
                        this.posts.clear();
                        this.loading = false;
                        this.exhausted = false;
                        this.load_more(cx);
                        reload_feed(cx);
                    }
                    Err(e) => this.notice = Some(tr!("Unfollowing failed: {error}", error = e)),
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
}

impl Render for ProfileView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let social = (self.follows.is_some() || self.followers.is_some()).then(|| {
            let follows = self
                .follows
                .as_ref()
                .map(|list| self.social_list(SocialKind::Follows, list, cx));
            let followers = self
                .followers
                .as_ref()
                .map(|list| self.social_list(SocialKind::Followers, list, cx));
            v_flex().gap_2().children(follows).children(followers)
        });
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let bio = cache
            .profile(&self.pubkey)
            .map(|profile| profile.bio.trim())
            .filter(|bio| !bio.is_empty());
        if let Some((editor, _)) = &self.editor {
            return v_flex()
                .id("profile-editor")
                .size_full()
                .p_4()
                .overflow_y_scroll()
                .child(editor.clone());
        }
        let edit = self.own.then(|| {
            Button::new("edit-profile")
                .label(tr!("Edit profile"))
                .outline()
                .small()
                .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx)))
        });
        // Everything the user does about this user is in one row: Message, Call and
        // Follow, then Mute and Block. The row wraps where it is wider than the window.
        let actions = (!self.own).then(|| {
            let following = self.following == Some(true);
            let muted = self.moderation.is_some_and(|m| m.muted);
            let blocked = self.moderation.is_some_and(|m| m.blocked);
            let moderation_disabled = self.moderation.is_none() || self.moderating;
            let follow = Button::new("follow")
                .label(if following {
                    tr!("Unfollow")
                } else {
                    tr!("Follow")
                })
                .small()
                .disabled(self.following.is_none() || self.toggling || blocked)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_follow(window, cx)));
            let pubkey = self.pubkey.clone();
            h_flex()
                .flex_wrap()
                .gap_2()
                .flex_shrink_0()
                .max_w_full()
                .child(
                    Button::new("profile-message")
                        .label(tr!("Message"))
                        .outline()
                        .small()
                        .on_click(move |_, _, cx| open_conversation(pubkey.clone(), cx)),
                )
                .child(
                    Button::new("profile-call")
                        .label(tr!("Call"))
                        .outline()
                        .small()
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, _, cx| this.start_call(cx))),
                )
                .child(if following {
                    follow.outline()
                } else {
                    follow.primary()
                })
                .child(
                    Button::new("mute")
                        .label(if muted { tr!("Unmute") } else { tr!("Mute") })
                        .outline()
                        .small()
                        .disabled(moderation_disabled)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                )
                .child(
                    Button::new("block")
                        .label(if blocked {
                            tr!("Unblock")
                        } else {
                            tr!("Block")
                        })
                        .outline()
                        .small()
                        .disabled(moderation_disabled)
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_block(window, cx))),
                )
                .when(cache.can_report(), |row| {
                    row.child(
                        Button::new("report-user")
                            .label(tr!("Report"))
                            .outline()
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| this.report(window, cx))),
                    )
                })
        });
        let header = v_flex()
            .gap_3()
            .p_4()
            .border_b_1()
            .border_color(theme.border)
            // The buttons wrap under Back, the avatar and the name once those would get
            // less than `IDENTITY_MIN_WIDTH` beside them.
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_3()
                    .items_center()
                    .child(
                        h_flex()
                            .flex_grow(1.)
                            .flex_basis(IDENTITY_MIN_WIDTH)
                            .min_w_0()
                            .gap_3()
                            .items_center()
                            .child(
                                Button::new("profile-back")
                                    .label(tr!("Back"))
                                    .ghost()
                                    .label_at_start(Size::Small)
                                    .on_click(|_, _, cx| go_back(cx)),
                            )
                            .child(
                                avatar(cache, &self.pubkey)
                                    .scaled(Size::Large)
                                    .flex_shrink_0(),
                            )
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
                            ),
                    )
                    .children(actions)
                    .children(edit),
            )
            .when_some(bio, |this, bio| this.child(body("profile-bio", bio, cache)))
            .children(social)
            .when_some(
                self.access.filter(|_| self.following == Some(true)),
                |this, access| {
                    this.child(
                        div()
                            .id("follow-access")
                            .test_support()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(Self::access_note(access)),
                    )
                },
            )
            .when_some(self.notice.clone(), |this, notice| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(notice),
                )
            });
        let mut ids = vec![(
            "pubkey".to_string(),
            tr!("Public key"),
            self.pubkey.to_string(),
        )];
        for (ix, id) in self.node_ids.iter().enumerate() {
            let label = if self.node_ids.len() > 1 {
                tr!("Node ID {number}", number = ix + 1)
            } else {
                tr!("Node ID")
            };
            ids.push((format!("node-{ix}"), label, id.to_string()));
        }
        let qr_target = (self.pubkey.clone(), self.node_ids.first().cloned());
        // Buttons rather than links of the rows' small text, too small to tap on a phone;
        // in a narrow window (a phone's) they are as tall as a finger needs, and those of
        // the public key go on a line of their own.
        let narrow =
            window.viewport_size().width < crate::app::NARROW_WIDTH.to_pixels(window.rem_size());
        let sized = move |button: Button| {
            let button = button.ghost().flex_none();
            if narrow {
                button.h(rems(2.75)).min_w(rems(3.5))
            } else {
                button.small()
            }
        };
        let ids = v_flex()
            .gap_1()
            .children(ids.into_iter().map(|(key, label, id)| {
                let copied = self.copied.as_deref() == Some(key.as_str());
                let own_line = narrow && key == "pubkey";
                let qr = (key == "pubkey").then(|| {
                    let (pubkey, node_id) = qr_target.clone();
                    sized(Button::new("show-qr").label(tr!("QR"))).on_click(move |_, window, cx| {
                        crate::qr::open_profile_qr(&pubkey, node_id.as_ref(), window, cx)
                    })
                });
                let link = (key == "pubkey").then(|| {
                    sized(
                        Button::new("copy-link").label(match self.copied.as_deref() {
                            _ if self.linking => tr!("Copying..."),
                            Some("link") => tr!("Link copied"),
                            Some("app-link") => tr!("App link copied"),
                            _ => tr!("Link"),
                        }),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.copy_link(cx)))
                });
                let copy = sized(
                    Button::new(SharedString::from(format!("copy-{key}"))).label(if copied {
                        tr!("Copied")
                    } else {
                        tr!("Copy")
                    }),
                )
                .on_click({
                    let (key, id) = (key.clone(), id.clone());
                    cx.listener(move |this, _, _, cx| this.copy(key.clone(), id.clone(), cx))
                });
                let buttons = h_flex()
                    .gap_1()
                    .flex_none()
                    .child(copy)
                    .children(qr)
                    .children(link);
                let line = h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .w(rems(5.))
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("key-{key}")))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(id),
                    );
                if own_line {
                    v_flex().text_xs().child(line).child(buttons.pl(rems(5.25)))
                } else {
                    line.text_xs().child(buttons)
                }
            }));
        let header = header.child(ids);

        let mut heading = if self.posts.is_empty() {
            tr!("Posts")
        } else if self.exhausted {
            tr!("Posts ({count})", count = self.posts.len())
        } else {
            tr!("Posts ({count}+)", count = self.posts.len())
        };
        if let Some(stored) = self.stored {
            heading = match self.remote_total {
                Some(total) => tr!(
                    "{posts} - {stored} / {total} synced",
                    posts = heading,
                    stored = stored,
                    total = total
                ),
                None => tr!(
                    "{posts} - {stored} synced",
                    posts = heading,
                    stored = stored
                ),
            };
        }
        let filters = h_flex()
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
                    .child(heading),
            )
            .children(MediaFilter::ALL.into_iter().map(|filter| {
                let selected = filter == self.filter;
                div()
                    .id(SharedString::from(format!("filter-{}", filter.label())))
                    .test_support()
                    .text_sm()
                    .cursor_pointer()
                    .when(selected, |this| this.font_weight(FontWeight::SEMIBOLD))
                    .when(!selected, |this| this.text_color(theme.muted_foreground))
                    .child(crate::translate::text(filter.label()))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_filter(filter, cx)))
            }));
        let posts = if self.posts.is_empty() {
            div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(if self.loading || self.syncing {
                    tr!("Loading posts...")
                } else if self.filter == MediaFilter::All {
                    tr!("No posts yet.")
                } else {
                    tr!("No posts of this kind.")
                })
                .into_any_element()
        } else {
            self.posts.element(cx)
        };
        v_flex()
            .id("profile")
            .size_full()
            .child(header)
            .child(filters)
            .child(posts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app;
    use crate::app::tests::shows;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AnyWindowHandle, AppContext, Bounds, Point, TestAppContext, WindowBounds, WindowOptions,
        px, size,
    };
    use protocol::test_util::*;

    fn open(pubkey: Pubkey, cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ProfileView>) {
        open_sized(pubkey, size(px(600.), px(800.)), cx)
    }

    fn open_sized(
        pubkey: Pubkey,
        window_size: gpui_kit::Size<gpui_kit::Pixels>,
        cx: &mut TestAppContext,
    ) -> (AnyWindowHandle, Entity<ProfileView>) {
        let opening = cx.update(|cx| {
            let cache = cx.new(Cache::new);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: window_size,
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| {
                cx.new(|cx| ProfileView::new(pubkey, cache, cx))
            })
        });
        crate::opened(opening, cx)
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
                api::create_post(&state, api::NewPost::text(format!("post {i}"))).await?;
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
        let other = pk("other");
        let (_, view) = open(other.clone(), cx);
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
    fn the_profile_says_why_a_followed_users_posts_do_not_arrive(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        node.set_profile("Tess");
        let bea = TestNode::start_peer();
        bea.run(|state| async move {
            api::save_my_profile(
                &state,
                "Bea".into(),
                String::new(),
                None,
                None,
                "listed".into(),
            )
            .await
        });
        node.introduce(&bea);
        let (window, view) = open(bea.pubkey(), cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| settled(view) && view.following.is_some())
        });
        assert!(!shows(window, "follow-access", cx));

        // Bea's profile is Listed: the request waits, and the profile says so.
        view.update(cx, |view, cx| {
            view.set_transport_hint(bea.node_id());
            view.follow(cx)
        });
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.access == Some(FollowAccess::Pending))
        });
        assert!(shows(window, "follow-access", cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.following, Some(true));
            assert_eq!(view.notice, None);
        });

        // Once she denies it, a later sync learns that, and the node's event reaches the
        // profile.
        let tess = node.pubkey();
        assert!(bea.run(move |state| async move { api::deny_follow_request(&state, tess).await }));
        let asked = bea.pubkey();
        node.run(move |state| async move {
            api::let_follow_request_be_sent_again(&state, &asked);
            Ok(())
        });
        view.update(cx, |view, cx| view.sync(cx));
        wait_until(cx, |cx| view.read_with(cx, |view, _| !view.syncing));
        view.update(cx, |view, cx| view.access_changed(&bea.pubkey(), cx));
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.access == Some(FollowAccess::Denied))
        });
        assert_eq!(view.read_with(cx, |view, _| view.notice.clone()), None);

        // Unfollowed, her device still refuses, and the profile says whom she shares with.
        let unfollowed = bea.pubkey();
        node.run(move |state| async move { api::unfollow_user(&state, unfollowed).await });
        view.update(cx, |view, cx| {
            view.following = Some(false);
            view.access_changed(&bea.pubkey(), cx);
            view.sync(cx)
        });
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| !view.syncing && view.access.is_none())
        });
        assert!(!shows(window, "follow-access", cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.notice.clone()).as_deref(),
            Some("This user shares their posts with approved followers only.")
        );
    }

    /// In a phone-width window the buttons wrap under the name, which keeps its width.
    #[gpui_kit::test]
    fn a_narrow_header_keeps_the_name_beside_the_avatar(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let _node = TestNode::start(cx);
        let other = pk("other");
        let (window, view) = open_sized(other.clone(), size(px(360.), px(800.)), cx);
        wait_until(cx, |cx| view.read_with(cx, |view, _| settled(view)));
        let bounds = |id: &'static str, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).bounds()
            })
            .expect("profile window")
        };
        let name = bounds("profile-name", cx);
        assert!(name.size.width >= px(100.), "{name:?}");
        for id in ["profile-message", "profile-call", "follow", "mute", "block"] {
            let button = bounds(id, cx);
            assert!(button.top() >= name.bottom(), "{id}: {button:?} {name:?}");
            assert!(button.right() <= px(360.), "{id}: {button:?}");
        }
        // The public key's buttons are on a line of their own, tall enough to tap.
        let rem = cx
            .update_window(window, |_, window, _| window.rem_size())
            .expect("profile window");
        let copy = bounds("copy-pubkey", cx);
        for id in ["copy-pubkey", "show-qr", "copy-link"] {
            let button = bounds(id, cx);
            assert!(button.size.height >= rem * 2.75, "{id}: {button:?}");
            assert!(button.right() <= px(360.), "{id}: {button:?}");
            assert_eq!(button.top(), copy.top(), "{id}: {button:?}");
        }
        assert!(copy.top() >= bounds("key-pubkey", cx).bottom());
        // A wide window keeps them on one line.
        let (window, view) = open_sized(other.clone(), size(px(900.), px(800.)), cx);
        wait_until(cx, |cx| view.read_with(cx, |view, _| settled(view)));
        let (name, follow, block) = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find("profile-name").bounds(),
                    window.find("follow").bounds(),
                    window.find("block").bounds(),
                )
            })
            .expect("profile window");
        assert!(follow.top() < name.bottom(), "{follow:?} {name:?}");
        assert_eq!(block.top(), follow.top(), "{block:?} {follow:?}");
        // And the key's buttons small, beside it.
        let qr = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("show-qr").bounds()
            })
            .expect("profile window");
        assert!(qr.size.height < px(32.), "{qr:?}");
    }

    #[gpui_kit::test]
    fn profile_cards_name_only_the_authors_of_reposted_posts(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let theirs = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Bea")).await
        });
        node.befriend(&peer);
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        let own = node
            .run(|state| async move { api::create_post(&state, api::NewPost::text("Mine")).await });
        let (id, author) = (theirs.id.clone(), theirs.author.clone());
        let repost = node.run(move |state| async move {
            api::create_post(
                &state,
                api::NewPost {
                    quote_of: Some(id),
                    quote_of_author: Some(author),
                    ..Default::default()
                },
            )
            .await
        });
        let (window, _app) = app::tests::open(cx, node.take_events());
        let card = |what: &str, post: &Post| format!("{what}-{}", post.id);

        // The feed names every author.
        wait_until(cx, |cx| shows(window, &card("author", &repost), cx));
        assert!(shows(window, &card("author", &own), cx));

        // The own profile leaves out its owner but names Bea on the repost.
        cx.update(|cx| app::open_profile(node.pubkey(), cx));
        wait_until(cx, |cx| shows(window, &card("time", &own), cx));
        wait_until(cx, |cx| shows(window, &card("author", &repost), cx));
        assert!(!shows(window, &card("author", &own), cx));
    }

    #[gpui_kit::test]
    fn unfollowing_muting_and_blocking_update_the_feed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let post = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Bea")).await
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

        // Blocking asks first, and Cancel leaves the user as they were.
        cx.update(|cx| app::open_profile(peer.pubkey(), cx));
        let toggle_block = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                profile.update(cx, |p, cx| p.toggle_block(window, cx));
            })
            .expect("app window");
            cx.run_until_parked();
        };
        toggle_block(cx);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        profile.read_with(cx, |p, _| {
            assert!(p.moderation.is_some_and(|m| !m.blocked) && !p.moderating);
        });
        toggle_block(cx);
        cx.simulate_prompt_answer("Block");
        wait_until(cx, |cx| {
            profile.read_with(cx, |p, _| p.moderation.is_some_and(|m| m.blocked))
        });
        profile.read_with(cx, |p, _| {
            assert!(p.moderation.is_some_and(|m| m.blocked && !m.muted));
            assert_eq!(p.following, Some(false));
        });
        // Unblocking does not ask.
        toggle_block(cx);
        assert!(!cx.has_pending_prompt());
        wait_until(cx, |cx| {
            profile.read_with(cx, |p, _| p.moderation.is_some_and(|m| !m.blocked))
        });
    }

    #[gpui_kit::test]
    fn blocking_deletes_the_users_posts_only_when_asked_to(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        let dir = tempfile::tempdir().unwrap();
        let picture = crate::test_node::png_file(dir.path());
        peer.run(move |state| async move {
            let avatar = api::add_blob_from_file(&state, &picture).await?;
            api::save_my_profile(
                &state,
                "Bea".into(),
                String::new(),
                Some(avatar.hash),
                Some(avatar.ticket),
                "public".into(),
            )
            .await
        });
        let post = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Bea")).await
        });
        node.befriend(&peer);
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        let stored = |node: &TestNode| {
            let id = post.id.clone();
            node.run(move |state| async move { api::get_post(&state, id).await })
                .is_some()
        };
        // The blobs the node stores: only Bea's avatar, once it is downloaded.
        let blobs = |node: &TestNode| {
            node.run(|state| async move { api::get_media_usage(&state).await })
                .files
        };
        assert!(stored(&node));
        // Only the content of a blocked user can be deleted.
        let bea = peer.pubkey();
        let refused = node.run(move |state| async move {
            Ok(api::delete_blocked_user_content(&state, bea).await.is_err())
        });
        assert!(refused);
        assert!(stored(&node));

        let (window, app) = app::tests::open(cx, node.take_events());
        cx.update(|cx| app::open_profile(peer.pubkey(), cx));
        cx.run_until_parked();
        let profile = app
            .read_with(cx, |app, _| app.profile())
            .expect("profile view");
        wait_until(cx, |cx| {
            profile.read_with(cx, |p, _| p.moderation.is_some())
        });
        let bea = peer.pubkey();
        let has_avatar = |cx: &mut TestAppContext| {
            profile.read_with(cx, |p, cx| p.cache.read(cx).avatar(&bea).is_some())
        };
        wait_until(cx, |cx| has_avatar(cx));
        assert_eq!(blobs(&node), 1);
        let toggle_block = |cx: &mut TestAppContext, answer: Option<&str>| {
            cx.update_window(window, |_, window, cx| {
                profile.update(cx, |p, cx| p.toggle_block(window, cx));
            })
            .expect("app window");
            cx.run_until_parked();
            if let Some(answer) = answer {
                cx.simulate_prompt_answer(answer);
            }
            let blocked = answer.is_some();
            wait_until(cx, |cx| {
                profile.read_with(cx, |p, _| {
                    !p.moderating && p.moderation.is_some_and(|m| m.blocked == blocked)
                })
            });
        };

        // A block alone hides the posts and the avatar, and keeps them.
        toggle_block(cx, Some("Block"));
        wait_until(cx, |cx| !has_avatar(cx));
        assert!(stored(&node));
        toggle_block(cx, None);
        wait_until(cx, |cx| has_avatar(cx));
        assert_eq!(blobs(&node), 1);
        // Asked to, it deletes the posts, and the media cleanup removes the avatar.
        toggle_block(cx, Some("Block and delete"));
        assert!(!stored(&node));
        wait_until(cx, |cx| !has_avatar(cx));
        wait_until(cx, |_| blobs(&node) == 0);
    }

    #[gpui_kit::test]
    fn links_to_a_profile_and_to_posts_are_copied(cx: &mut TestAppContext) {
        use crate::cache::LinkCopy;
        use crate::test_server::discovery_with_pages;
        use protocol::links::{post_link, profile_link};

        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let theirs = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Bea")).await
        });
        node.befriend(&peer);
        let (bea, tess) = (peer.pubkey(), node.pubkey());
        let author = bea.clone();
        node.run(move |state| async move { api::sync_posts(&state, author).await });
        let own = node
            .run(|state| async move { api::create_post(&state, api::NewPost::text("Mine")).await });
        // A server that shows Bea's profile and her post.
        let pages = vec![format!("/user/{bea}"), format!("/post/{bea}/{}", theirs.id)];
        let server = discovery_with_pages("Server", Vec::new(), Vec::new(), pages);
        let url = server.url().to_string();

        let click = |cx: &mut TestAppContext, window: AnyWindowHandle, id: &str| {
            let id = SharedString::from(id.to_string());
            wait_until(cx, |cx| {
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    window.try_find(id.clone()).is_some()
                })
                .expect("profile window")
            });
            cx.update_window(window, |_, window, cx| window.click(id, cx))
                .expect("profile window");
        };
        let clipboard =
            |cx: &mut TestAppContext| cx.read_from_clipboard().and_then(|item| item.text());
        // Click Link on the profile and return what was copied, of which kind.
        let copy_profile_link =
            |cx: &mut TestAppContext, window: AnyWindowHandle, view: &Entity<ProfileView>| {
                view.update(cx, |view, _| view.copied = None);
                click(cx, window, "copy-link");
                wait_until(cx, |cx| view.read_with(cx, |view, _| view.copied.is_some()));
                let kind = view.read_with(cx, |view, _| view.copied.clone());
                (kind.unwrap_or_default(), clipboard(cx).unwrap_or_default())
            };
        // Click Copy link on the post `id` and return what was copied, of which kind.
        let copy_post_link = |cx: &mut TestAppContext,
                              window: AnyWindowHandle,
                              view: &Entity<ProfileView>,
                              id: &protocol::Id| {
            let state = |cx: &mut TestAppContext| {
                view.read_with(cx, |view, cx| view.cache.read(cx).link_copy(id))
            };
            // "Copied" of an earlier click leaves after its time.
            cx.executor().advance_clock(Duration::from_secs(3));
            wait_until(cx, |cx| state(cx).is_none());
            click(cx, window, &format!("link-{id}"));
            wait_until(cx, |cx| {
                matches!(state(cx), Some(LinkCopy::Web | LinkCopy::App))
            });
            (state(cx), clipboard(cx).unwrap_or_default())
        };

        // Without a server, the links are the ones the app opens.
        let (theirs_window, their_profile) = open(bea.clone(), cx);
        wait_until(cx, |cx| {
            their_profile.read_with(cx, |view, _| !view.node_ids.is_empty())
        });
        let device = their_profile.read_with(cx, |view, _| view.node_ids[0].clone());
        assert_eq!(
            copy_profile_link(cx, theirs_window, &their_profile),
            ("app-link".to_string(), profile_link(&bea, Some(&device)))
        );
        assert_eq!(
            copy_post_link(cx, theirs_window, &their_profile, &theirs.id),
            (Some(LinkCopy::App), post_link(&bea, &theirs.id))
        );

        // With a server that shows them, they are the addresses of its pages.
        let add = url.clone();
        node.run(move |state| async move { api::add_server(&state, add).await });
        assert_eq!(
            copy_profile_link(cx, theirs_window, &their_profile),
            ("link".to_string(), format!("{url}/user/{bea}"))
        );
        assert_eq!(
            copy_post_link(cx, theirs_window, &their_profile, &theirs.id),
            (
                Some(LinkCopy::Web),
                format!("{url}/post/{bea}/{}", theirs.id)
            )
        );

        // The user's own posts have a page once the user is registered as Public; the
        // server is not asked about them.
        let (own_window, own_profile) = open(tess.clone(), cx);
        assert_eq!(
            copy_post_link(cx, own_window, &own_profile, &own.id),
            (Some(LinkCopy::App), post_link(&tess, &own.id))
        );
        let register = url.clone();
        node.run(move |state| async move {
            api::register_with_server(&state, register, "public".to_string()).await
        });
        assert_eq!(
            copy_post_link(cx, own_window, &own_profile, &own.id),
            (Some(LinkCopy::Web), format!("{url}/post/{tess}/{}", own.id))
        );
        assert_eq!(
            copy_profile_link(cx, own_window, &own_profile),
            ("link".to_string(), format!("{url}/user/{tess}"))
        );
        let asked: Vec<String> = server
            .requests()
            .into_iter()
            .filter(|request| request.starts_with("HEAD "))
            .collect();
        assert_eq!(
            asked,
            [
                format!("HEAD /user/{bea}"),
                format!("HEAD /post/{bea}/{}", theirs.id)
            ]
        );
    }

    #[gpui_kit::test]
    fn posts_are_filtered_by_their_attachments_and_ids_copied(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = crate::test_node::png_file(dir.path());
        node.run(move |state| async move {
            api::create_post(&state, api::NewPost::text("Words")).await?;
            let picture = api::add_blob_from_file(&state, &path).await?;
            api::create_post(
                &state,
                api::NewPost {
                    content: "A picture".into(),
                    media: vec![picture],
                    ..Default::default()
                },
            )
            .await
        });
        let (window, view) = open(node.pubkey(), cx);
        let listed = |cx: &mut TestAppContext| {
            view.read_with(cx, |view, _| {
                let posts: Vec<String> = view
                    .posts
                    .posts()
                    .iter()
                    .map(|p| p.content.clone())
                    .collect();
                (settled(view), posts)
            })
        };
        let expect = |cx: &mut TestAppContext, posts: &[&str]| {
            wait_until(cx, |cx| {
                listed(cx)
                    == (
                        true,
                        posts.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
                    )
            });
        };
        expect(cx, &["A picture", "Words"]);
        let pick = |cx: &mut TestAppContext, label: &str| {
            let id = SharedString::from(format!("filter-{label}"));
            cx.update_window(window, |_, window, cx| window.click(id, cx))
                .expect("profile window");
            cx.run_until_parked();
        };
        pick(cx, "Images");
        expect(cx, &["A picture"]);
        pick(cx, "Text");
        expect(cx, &["Words"]);
        pick(cx, "Videos");
        expect(cx, &[]);
        pick(cx, "All");
        expect(cx, &["A picture", "Words"]);

        cx.update_window(window, |_, window, cx| window.click("copy-pubkey", cx))
            .expect("profile window");
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(node.pubkey().to_string()));
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| !view.node_ids.is_empty())
        });
        cx.update_window(window, |_, window, cx| window.click("copy-node-0", cx))
            .expect("profile window");
        let node_id = view.read_with(cx, |view, _| view.node_ids[0].clone());
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(node_id.to_string()));

        // QR shows the profile link with the first device, and copies it.
        let link = crate::qr::profile_link(&node.pubkey(), Some(&node_id));
        let shows = |cx: &mut TestAppContext, id: &str| {
            let id = SharedString::from(id.to_string());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(id).is_some()
            })
            .expect("profile window")
        };
        cx.update_window(window, |_, window, cx| window.click("show-qr", cx))
            .expect("profile window");
        cx.run_until_parked();
        assert!(shows(cx, "qr-code"));
        cx.update_window(window, |_, window, cx| window.click("copy-qr-link", cx))
            .expect("profile window");
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(link));
        cx.update_window(window, |_, window, cx| window.click("qr-close", cx))
            .expect("profile window");
        cx.run_until_parked();
        assert!(!shows(cx, "qr-code"));
    }

    #[gpui_kit::test]
    fn a_peers_follows_and_followers_open_from_their_profile(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let (window, view) = open(peer.pubkey(), cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| {
                view.follows.is_some() && view.followers.is_some()
            })
        });
        view.read_with(cx, |view, _| {
            let follows = view.follows.as_ref().expect("follows");
            assert!(!follows.hidden);
            assert_eq!(follows.pubkeys, [node.pubkey()]);
        });
        // The profiles of listed users load only once their rows are drawn.
        let cache = view.read_with(cx, |view, _| view.cache.clone());
        let tess = node.pubkey();
        let name = move |cx: &mut TestAppContext| {
            cache.read_with(cx, |cache, _| {
                cache.profile(&tess).map(|p| p.display_name.clone())
            })
        };
        assert_eq!(name(cx), None);
        assert!(!shows(window, "follows-0", cx));
        cx.update_window(window, |_, window, cx| window.click("toggle-follows", cx))
            .expect("profile window");
        assert!(shows(window, "follows-0", cx));
        wait_until(cx, |cx| name(cx).as_deref() == Some("Tess"));
        cx.update_window(window, |_, window, cx| window.click("toggle-followers", cx))
            .expect("profile window");
        assert!(!shows(window, "follows-0", cx));
    }
}
