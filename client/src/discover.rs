//! The Discover page: the users, posts and trending tags of a discovery server the user
//! added, with search.

use crate::app::{open_profile, open_servers, reload_feed};
use crate::bridge::Node;
use crate::scale::ScaledAvatar;
use crate::translate::{tr, tr_key, tr_n};
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AnyWindowHandle, AppContext, Context, Entity, FontWeight, IntoElement,
    ParentElement, PromptLevel, Render, SharedString, Styled, Subscription, TestSupportExt, Window,
    div, prelude::*,
};
use jiff::tz::TimeZone;
use node::api::{self, FollowOutcome};
use node::error::CmdResult;
use node::types::ServerEntry;
use protocol::{Post, Pubkey, ServerUser, TrendingHashtag, short_id};
use std::collections::{HashMap, HashSet};
use std::future::Future;

/// Users and posts asked of a server at a time.
const RESULT_LIMIT: i64 = 50;
const TRENDING_LIMIT: i64 = 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiscoverTab {
    Users,
    Posts,
    Trending,
}

const TABS: [DiscoverTab; 3] = [
    DiscoverTab::Users,
    DiscoverTab::Posts,
    DiscoverTab::Trending,
];

/// The result list a search request fills.
#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    Users,
    Posts,
}

/// Each item once, in the order first listed.
fn dedupe<T, K: Clone + Eq + std::hash::Hash>(list: Vec<T>, key: impl Fn(&T) -> &K) -> Vec<T> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|item| seen.insert(key(item).clone()))
        .collect()
}

pub struct DiscoverView {
    /// The window, for reloads started without one.
    window: AnyWindowHandle,
    servers: Vec<ServerEntry>,
    /// The URL of the server shown.
    server: Option<String>,
    /// The server list was read once.
    loaded: bool,
    tab: DiscoverTab,
    input: Entity<InputState>,
    users: Vec<ServerUser>,
    posts: Vec<Post>,
    trending: Vec<TrendingHashtag>,
    loading_trending: bool,
    followed: HashSet<Pubkey>,
    /// The user whose follow is being changed.
    toggling: Option<Pubkey>,
    /// Counts server changes, so that answers from the previous server are dropped.
    generation: u64,
    /// The latest request of each result list, so that a slow earlier search does not
    /// replace a later one.
    latest: HashMap<&'static str, u64>,
    searches: usize,
    /// Whether the lists hold search results rather than the server's lists.
    searched: bool,
    /// The words the users and the posts were last read for ("" for the server's lists):
    /// a tab selected while other words are typed is searched for them.
    users_query: Option<String>,
    posts_query: Option<String>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl DiscoverView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Search users...")));
        let subscriptions = vec![cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.search(cx),
                InputEvent::Change => {
                    // A cleared search shows the server's lists again.
                    if this.searched && this.query(cx).is_empty() {
                        this.search(cx);
                    }
                    // Search is enabled only with text in the input.
                    cx.notify();
                }
                _ => {}
            },
        )];
        Self {
            window: window.window_handle(),
            servers: Vec::new(),
            server: None,
            loaded: false,
            tab: DiscoverTab::Users,
            input,
            users: Vec::new(),
            posts: Vec::new(),
            trending: Vec::new(),
            loading_trending: false,
            followed: HashSet::new(),
            toggling: None,
            generation: 0,
            latest: HashMap::new(),
            searches: 0,
            searched: false,
            users_query: None,
            posts_query: None,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// Read the server list and the follows again, each time the page opens. The server
    /// shown stays if it is still in the list.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move {
            let follows = api::get_follows(&state).await?;
            let servers = api::list_servers(&state).await?;
            Ok((follows, servers))
        });
        let handle = self.window;
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.loaded = true;
                    match result {
                        Ok((follows, servers)) => {
                            this.followed = follows.into_iter().map(|f| f.pubkey).collect();
                            this.servers = servers;
                            let kept = this
                                .server
                                .as_ref()
                                .is_some_and(|url| this.servers.iter().any(|s| s.url == *url));
                            if !kept {
                                match this.servers.first().map(|s| s.url.clone()) {
                                    Some(url) => this.select_server(url, window, cx),
                                    None => this.server = None,
                                }
                            }
                        }
                        Err(e) => {
                            this.error = Some(tr!("Failed to load servers: {error}", error = e))
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn select_server(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.server = Some(url);
        self.users.clear();
        self.posts.clear();
        self.trending.clear();
        self.error = None;
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.load_trending(cx);
        match self.tab {
            DiscoverTab::Users => self.load_users(cx),
            DiscoverTab::Posts => self.load_posts(cx),
            DiscoverTab::Trending => {}
        }
        cx.notify();
    }

    fn query(&self, cx: &Context<Self>) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    /// A request for the result list `list`; its answer is applied only if no later
    /// request for that list was made.
    fn search_request<T: 'static, F>(
        &mut self,
        list: List,
        failure: &'static str,
        request: impl FnOnce(String) -> F,
        apply: impl FnOnce(&mut Self, T) + 'static,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = CmdResult<T>> + 'static,
    {
        if self.server.is_none() {
            return;
        }
        let key = match list {
            List::Users => "users",
            List::Posts => "posts",
        };
        let id = {
            let latest = self.latest.entry(key).or_default();
            *latest += 1;
            *latest
        };
        self.searches += 1;
        self.error = None;
        let generation = self.generation;
        let url = self.server.clone().expect("checked above");
        let request = request(url);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                this.searches -= 1;
                if this.generation == generation && this.latest.get(key) == Some(&id) {
                    match result {
                        Ok(value) => apply(this, value),
                        Err(e) => {
                            this.error = Some(crate::translate::format(
                                failure,
                                &[("error", &e as &dyn std::fmt::Display)],
                            ))
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_users(&mut self, cx: &mut Context<Self>) {
        self.users_query = Some(String::new());
        let node = Node::global(cx);
        self.search_request(
            List::Users,
            tr_key!("Failed to load users: {error}"),
            move |url| {
                node.call(move |state| async move {
                    api::server_list_users(&state, url, Some(RESULT_LIMIT), None).await
                })
            },
            |this, response| this.users = dedupe(response.users, |u| &u.pubkey),
            cx,
        );
    }

    fn load_posts(&mut self, cx: &mut Context<Self>) {
        if self.users.is_empty() {
            // Post authors are named from the user list.
            self.load_users(cx);
        }
        self.posts_query = Some(String::new());
        let node = Node::global(cx);
        self.search_request(
            List::Posts,
            tr_key!("Failed to load posts: {error}"),
            move |url| {
                node.call(move |state| async move {
                    api::server_get_feed(&state, url, Some(RESULT_LIMIT), None).await
                })
            },
            |this, posts| this.posts = dedupe(posts, |p| &p.id),
            cx,
        );
    }

    /// Load the shown server's trending tags; the answer is dropped if another server
    /// was selected meanwhile.
    fn load_trending(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.server.clone() else {
            return;
        };
        self.loading_trending = true;
        let generation = self.generation;
        let fetch = Node::global(cx).call(move |state| async move {
            api::server_get_trending(&state, url, Some(TRENDING_LIMIT)).await
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading_trending = false;
                match result {
                    Ok(response) => this.trending = dedupe(response.hashtags, |t| &t.tag),
                    Err(e) => {
                        this.error = Some(tr!("Failed to load trending tags: {error}", error = e))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Search the selected tab for the words typed, or without any show the server's
    /// lists again. The other tab's list is read for the same words when it is selected.
    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if self.server.is_none() {
            return;
        }
        if query.is_empty() {
            self.searched = false;
            match self.tab {
                DiscoverTab::Users => self.load_users(cx),
                DiscoverTab::Posts => self.load_posts(cx),
                DiscoverTab::Trending => {}
            }
            return;
        }
        self.searched = true;
        match self.tab {
            DiscoverTab::Users => self.users_query = Some(query.clone()),
            DiscoverTab::Posts => self.posts_query = Some(query.clone()),
            DiscoverTab::Trending => {}
        }
        let node = Node::global(cx);
        match self.tab {
            DiscoverTab::Users => self.search_request(
                List::Users,
                tr_key!("Search failed: {error}"),
                move |url| {
                    node.call(move |state| async move {
                        api::server_search_users(&state, url, query, Some(RESULT_LIMIT)).await
                    })
                },
                |this, response| this.users = dedupe(response.users, |u| &u.pubkey),
                cx,
            ),
            DiscoverTab::Posts => self.search_request(
                List::Posts,
                tr_key!("Search failed: {error}"),
                move |url| {
                    node.call(move |state| async move {
                        api::server_search_posts(&state, url, query, Some(RESULT_LIMIT), None).await
                    })
                },
                |this, response| this.posts = dedupe(response.posts, |p| &p.id),
                cx,
            ),
            DiscoverTab::Trending => {}
        }
    }

    fn set_tab(&mut self, tab: DiscoverTab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        let placeholder = match tab {
            DiscoverTab::Users => tr!("Search users..."),
            DiscoverTab::Posts => tr!("Search posts..."),
            DiscoverTab::Trending => tr!("Search..."),
        };
        self.input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
        let empty = match tab {
            DiscoverTab::Users => self.users.is_empty(),
            DiscoverTab::Posts => self.posts.is_empty(),
            DiscoverTab::Trending => false,
        };
        let query = Some(self.query(cx));
        let read_for_other_words = match tab {
            DiscoverTab::Users => self.users_query != query,
            DiscoverTab::Posts => self.posts_query != query,
            DiscoverTab::Trending => false,
        };
        if empty || read_for_other_words {
            self.search(cx);
        }
        cx.notify();
    }

    /// Search the posts tagged `tag`.
    fn search_tag(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        let query = format!("#{tag}");
        self.input
            .update(cx, |input, cx| input.set_value(query, window, cx));
        self.set_tab(DiscoverTab::Posts, window, cx);
        self.search(cx);
    }

    /// Follow `pubkey` through the device the server lists, or unfollow them once the
    /// user confirms.
    fn toggle_follow(&mut self, pubkey: Pubkey, window: &mut Window, cx: &mut Context<Self>) {
        if self.toggling.is_some() {
            return;
        }
        self.error = None;
        if self.followed.contains(&pubkey) {
            self.unfollow(pubkey, window, cx);
            return;
        }
        let node_id = self
            .users
            .iter()
            .find(|u| u.pubkey == pubkey)
            .and_then(|u| u.transport_node_id.clone());
        let Some(node_id) = node_id else {
            self.error = Some(tr!("The server lists no Node ID for this user"));
            cx.notify();
            return;
        };
        self.toggling = Some(pubkey.clone());
        let expected = pubkey.clone();
        let follow = Node::global(cx).call(move |state| async move {
            api::follow_user(&state, node_id, Some(expected)).await
        });
        cx.spawn(async move |this, cx| {
            let result = follow.await;
            let _ = this.update(cx, |this, cx| {
                this.toggling = None;
                match result {
                    Ok(FollowOutcome::Followed) => {
                        this.followed.insert(pubkey);
                        crate::app::reload_mention_users(cx);
                    }
                    Ok(FollowOutcome::Pending) => {
                        // A pending request stores the follow too.
                        this.followed.insert(pubkey);
                        this.error = Some(tr!(
                            "Follow request sent. Their posts appear once they approve it."
                        ));
                    }
                    Ok(FollowOutcome::Denied) => {
                        this.error = Some(tr!("Follow request denied"));
                    }
                    Err(e) => this.error = Some(tr!("Failed to update follow: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn unfollow(&mut self, pubkey: Pubkey, window: &mut Window, cx: &mut Context<Self>) {
        let (unfollow, cancel) = (tr!("Unfollow"), tr!("Cancel"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Unfollow this user?"),
            Some(&tr!(
                "Their posts and the media of those posts will be deleted from your device."
            )),
            &[unfollow.as_ref(), cancel.as_ref()],
            cx,
        );
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let target = pubkey.clone();
            let Ok(()) = this.update(cx, |this, cx| {
                this.toggling = Some(target);
                cx.notify();
            }) else {
                return;
            };
            let target = pubkey.clone();
            let result = node
                .call(move |state| async move { api::unfollow_user(&state, target).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.toggling = None;
                match result {
                    Ok(()) => {
                        this.followed.remove(&pubkey);
                        reload_feed(cx);
                    }
                    Err(e) => this.error = Some(tr!("Failed to unfollow: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn user_row(&self, user: &ServerUser, own: &Pubkey, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let pubkey = &user.pubkey;
        let short = short_id(pubkey).to_string();
        let name = user
            .display_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| short.clone());
        let target = pubkey.clone();
        let follow = (pubkey != own).then(|| {
            let followed = self.followed.contains(pubkey);
            let toggling = self.toggling.as_ref() == Some(pubkey);
            let target = pubkey.clone();
            let button = Button::new(SharedString::from(format!("discover-follow-{pubkey}")))
                .label(if toggling {
                    "...".into()
                } else if followed {
                    tr!("Following")
                } else {
                    tr!("Follow")
                })
                .small()
                .disabled(toggling)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_follow(target.clone(), window, cx)
                }));
            if followed {
                button.outline()
            } else {
                button.primary()
            }
        });
        h_flex()
            .id(SharedString::from(format!("discover-user-{pubkey}")))
            .test_support()
            .gap_3()
            .px_4()
            .py_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .id(SharedString::from(format!("discover-open-{pubkey}")))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| open_profile(target.clone(), cx))
                    .child(
                        Avatar::new()
                            .name(name.clone())
                            .scaled(Size::Medium)
                            .flex_shrink_0(),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .font_family(theme.mono_font_family.clone())
                                    .child(short),
                            )
                            .when_some(user.bio.clone().filter(|b| !b.is_empty()), |this, bio| {
                                this.child(div().text_sm().child(bio))
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tr_n!("{n} post", "{n} posts", n = user.post_count)),
                    ),
            )
            .children(follow)
            .into_any_element()
    }

    fn post_row(&self, post: &Post, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let name = self
            .users
            .iter()
            .find(|u| u.pubkey == post.author)
            .and_then(|u| u.display_name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| short_id(&post.author).to_string());
        let date = crate::util::local_date(post.timestamp, &TimeZone::system())
            .strftime("%b %-d, %Y")
            .to_string();
        let author = post.author.clone();
        v_flex()
            .id(SharedString::from(format!("discover-post-{}", post.id)))
            .test_support()
            .gap_1()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id(SharedString::from(format!("discover-author-{}", post.id)))
                            .test_support()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.link)
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .child(name)
                            .on_click(move |_, _, cx| open_profile(author.clone(), cx)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(date),
                    ),
            )
            .child(div().child(post.content.clone()))
            .into_any_element()
    }

    fn results(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let empty = |text: SharedString| {
            div()
                .id("discover-empty")
                .test_support()
                .p_4()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };
        if self.searches > 0 {
            return vec![
                div()
                    .p_4()
                    .text_color(muted)
                    .child(tr!("Searching..."))
                    .into_any_element(),
            ];
        }
        match self.tab {
            DiscoverTab::Users if self.users.is_empty() => vec![empty(tr!("No users found."))],
            DiscoverTab::Users => {
                let own = Node::global(cx).pubkey().clone();
                self.users
                    .iter()
                    .map(|user| self.user_row(user, &own, cx))
                    .collect()
            }
            DiscoverTab::Posts if self.posts.is_empty() => {
                vec![empty(if self.query(cx).is_empty() {
                    tr!("Search for posts above.")
                } else {
                    tr!("No posts found.")
                })]
            }
            DiscoverTab::Posts => self.posts.iter().map(|p| self.post_row(p, cx)).collect(),
            DiscoverTab::Trending if self.loading_trending => vec![
                div()
                    .p_4()
                    .text_color(muted)
                    .child(tr!("Loading..."))
                    .into_any_element(),
            ],
            DiscoverTab::Trending if self.trending.is_empty() => {
                vec![empty(tr!("No trending topics yet."))]
            }
            DiscoverTab::Trending => {
                let theme = cx.theme();
                let (border, muted) = (theme.border, theme.muted_foreground);
                self.trending
                    .iter()
                    .enumerate()
                    .map(|(ix, trend)| {
                        let tag = trend.tag.clone();
                        h_flex()
                            .id(SharedString::from(format!("trend-{ix}")))
                            .test_support()
                            .gap_3()
                            .px_4()
                            .py_2()
                            .items_center()
                            .border_b_1()
                            .border_color(border)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.search_tag(&tag, window, cx)
                            }))
                            .child(div().w_6().text_color(muted).child(format!("{}", ix + 1)))
                            .child(
                                v_flex()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!("#{}", trend.tag)),
                                    )
                                    .child(div().text_xs().text_color(muted).child(tr_n!(
                                        "{n} post",
                                        "{n} posts",
                                        n = trend.post_count
                                    ))),
                            )
                            .into_any_element()
                    })
                    .collect()
            }
        }
    }

    #[cfg(test)]
    pub fn users(&self) -> &[ServerUser] {
        &self.users
    }

    #[cfg(test)]
    pub fn tab(&self) -> DiscoverTab {
        self.tab
    }
}

impl Render for DiscoverView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let page = v_flex().size_full();
        if !self.loaded {
            return page.child(
                div()
                    .p_4()
                    .text_color(theme.muted_foreground)
                    .child(tr!("Loading...")),
            );
        }
        if self.servers.is_empty() {
            return page.child(
                v_flex()
                    .id("no-servers")
                    .test_support()
                    .p_6()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!("No servers added")),
                    )
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(tr!("Add a discovery server to discover users and content.")),
                    )
                    .child(
                        Button::new("open-servers")
                            .label(tr!("Servers"))
                            .small()
                            .on_click(|_, _, cx| open_servers(cx)),
                    ),
            );
        }
        let chips = (self.servers.len() > 1).then(|| {
            h_flex().gap_1().px_4().pt_2().flex_wrap().children(
                self.servers.iter().enumerate().map(|(ix, server)| {
                    let url = server.url.clone();
                    let button = Button::new(SharedString::from(format!("server-{ix}")))
                        .label(if server.name.is_empty() {
                            server.url.clone()
                        } else {
                            server.name.clone()
                        })
                        .small()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.server.as_ref() != Some(&url) {
                                this.select_server(url.clone(), window, cx);
                            }
                        }));
                    if self.server.as_ref() == Some(&server.url) {
                        button.primary()
                    } else {
                        button.ghost()
                    }
                }),
            )
        });
        let empty_query = self.query(cx).is_empty();
        let search = h_flex()
            .gap_2()
            .px_4()
            .py_2()
            .child(div().flex_1().child(Input::new(&self.input)))
            .child(
                Button::new("discover-search")
                    .label(if self.searches > 0 {
                        "...".into()
                    } else {
                        tr!("Search")
                    })
                    .small()
                    .primary()
                    .disabled(empty_query || self.searches > 0)
                    .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
            );
        let selected = TABS.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        let tabs = TabBar::new("discover-tabs")
            .underline()
            .selected_index(selected)
            .child(Tab::new().label(tr!("Users")))
            .child(Tab::new().label(tr!("Posts")))
            .child(Tab::new().label(tr!("Trending")))
            .on_click(cx.listener(|this, ix: &usize, window, cx| {
                this.set_tab(TABS[*ix], window, cx);
            }));
        let error = self.error.clone().map(|error| {
            div()
                .id("discover-error")
                .test_support()
                .px_4()
                .py_1()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(error)
        });
        let results = self.results(cx);
        page.children(chips)
            .child(search)
            .child(tabs)
            .children(error)
            .child(
                div()
                    .id("discover-results")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(v_flex().children(results)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use crate::test_server::{TestServer, discovery, user};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, TestAppContext};
    use protocol::test_util::*;

    fn act(
        window: AnyWindowHandle,
        cx: &mut TestAppContext,
        action: impl FnOnce(&mut Window, &mut gpui_kit::App),
    ) {
        cx.update_window(window, |_, window, cx| action(window, cx))
            .expect("app window");
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn a_servers_users_posts_and_tags_are_browsed_and_searched(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let bea = TestNode::start_peer();
        node.set_profile("Tess");
        bea.set_profile("Bea");
        node.introduce(&bea);
        let post = bea.run(|state| async move {
            api::create_post(
                &state,
                api::NewPost {
                    content: "Learning #rust".into(),
                    ..Default::default()
                },
            )
            .await
        });
        let (tess, b) = (node.pubkey(), bea.pubkey());
        let nameless = &pk("nameless");
        let first = discovery(
            "First",
            vec![
                user(&b, "Bea", Some(&bea.node_id())),
                user(&tess, "Tess", None),
                user(nameless, "", None),
            ],
            vec![post.clone()],
        );
        let second = discovery("Second", vec![user(nameless, "Other", None)], Vec::new());
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.discover().clone());

        // Without a server the page says how to add one.
        click(window, "nav-discover", cx);
        wait_until(cx, |cx| shows(window, "no-servers", cx));

        let add = |server: &TestServer| {
            let url = server.url().to_string();
            node.run(move |state| async move { api::add_server(&state, url).await });
        };
        add(&first);
        click(window, "nav-feed", cx);
        click(window, "nav-discover", cx);
        wait_until(cx, |cx| shows(window, &format!("discover-user-{b}"), cx));
        assert!(!shows(window, &format!("discover-follow-{tess}"), cx));
        assert!(shows(window, &format!("discover-follow-{nameless}"), cx));

        // Following goes through the device the server names, with the key it lists.
        let followed = |cx: &mut TestAppContext| {
            view.read_with(cx, |view, _| {
                view.followed.contains(&b) && view.toggling.is_none()
            })
        };
        click(window, &format!("discover-follow-{b}"), cx);
        wait_until(cx, followed);
        let follows = node.run(|state| async move { api::get_follows(&state).await });
        assert!(follows.iter().any(|f| f.pubkey == b));
        click(window, &format!("discover-follow-{nameless}"), cx);
        cx.run_until_parked();
        let error = view.read_with(cx, |view, _| view.error.clone());
        assert_eq!(
            error.as_deref(),
            Some("The server lists no Node ID for this user")
        );

        click(window, &format!("discover-follow-{b}"), cx);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(followed(cx));
        click(window, &format!("discover-follow-{b}"), cx);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Unfollow");
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.followed.is_empty())
        });

        let input = view.read_with(cx, |view, _| view.input.clone());
        act(window, cx, |window, cx| {
            input.update(cx, |input, cx| input.set_value("bea", window, cx))
        });
        click(window, "discover-search", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.users().len() == 1 && view.searches == 0)
        });
        assert!(
            first
                .requests()
                .iter()
                .any(|r| r.starts_with("GET /api/v1/users/search?q=bea&"))
        );

        // Searching with the input cleared shows the server's list again.
        act(window, cx, |window, cx| {
            input.update(cx, |input, cx| input.set_value("", window, cx))
        });
        view.update(cx, |view, cx| view.search(cx));
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.users().len() == 3 && view.searches == 0)
        });

        // A trending tag searches the posts that carry it.
        act(window, cx, |window, cx| {
            window.within("discover-tabs").click(2usize, cx)
        });
        wait_until(cx, |cx| shows(window, "trend-0", cx));
        click(window, "trend-0", cx);
        assert_eq!(view.read_with(cx, |view, _| view.tab()), DiscoverTab::Posts);
        wait_until(cx, |cx| {
            shows(window, &format!("discover-post-{}", post.id), cx)
        });
        assert!(
            first
                .requests()
                .iter()
                .any(|r| r.starts_with("GET /api/v1/posts/search?q=%23rust&"))
        );
        click(window, &format!("discover-author-{}", post.id), cx);
        wait_until(cx, |cx| shows(window, "profile-name", cx));

        // A server added since shows its own users, and the search starts over.
        add(&second);
        click(window, "nav-discover", cx);
        act(window, cx, |window, cx| {
            window.within("discover-tabs").click(0usize, cx)
        });
        let mut ix = None;
        wait_until(cx, |cx| {
            ix = view.read_with(cx, |view, _| {
                view.servers.iter().position(|s| s.name == "Second")
            });
            ix.is_some()
        });
        let first_url = Some(first.url().to_string());
        assert_eq!(view.read_with(cx, |view, _| view.server.clone()), first_url);
        click(window, &format!("server-{}", ix.expect("found above")), cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| {
                view.users().len() == 1 && view.users()[0].pubkey == nameless
            })
        });
        assert!(input.read_with(cx, |input, _| input.value().is_empty()));
    }
}
