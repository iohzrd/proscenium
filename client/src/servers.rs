//! The Servers page: the discovery servers the user added, with adding and removing them,
//! and a server's details: its statistics, registration with a visibility, trending tags
//! and recent posts.

use crate::align::AlignLabel;
use crate::app::open_profile;
use crate::bridge::Node;
use crate::translate::{text, tr, tr_key};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, PromptLevel,
    Render, SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*,
};
use jiff::tz::TimeZone;
use node::api;
use node::types::ServerEntry;
use protocol::{Post, ServerInfo, TrendingHashtag, short_id};
use std::collections::HashSet;

/// Recent posts and trending tags shown for a server.
const FEED_LIMIT: i64 = 20;
const TRENDING_LIMIT: i64 = 10;

/// Whether requests to `url` go without TLS.
fn is_unencrypted(url: &str) -> bool {
    url.trim().to_lowercase().starts_with("http://")
}

/// Whether `url` is an absolute http or https URL with a host, checked before asking the
/// node, which checks again.
fn is_server_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|rest| {
        rest.split(['/', '?', '#'])
            .next()
            .is_some_and(|h| !h.is_empty())
    })
}

/// Each item once, in the order first listed.
fn dedupe<T, K: Clone + Eq + std::hash::Hash>(list: Vec<T>, key: impl Fn(&T) -> &K) -> Vec<T> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|item| seen.insert(key(item).clone()))
        .collect()
}

/// The visibility of a registration as the node names it, as shown in a text.
fn visibility_text(visibility: &str) -> SharedString {
    match visibility {
        "public" => tr!("public"),
        "listed" => tr!("listed"),
        "private" => tr!("private"),
        other => other.to_string().into(),
    }
}

/// A message about the last action.
struct Notice {
    text: SharedString,
    error: bool,
}

/// The server whose details are shown.
struct Detail {
    url: String,
    info: Option<ServerInfo>,
    loading_info: bool,
    feed: Vec<Post>,
    trending: Vec<TrendingHashtag>,
    loading_feed: bool,
}

pub struct ServersView {
    servers: Vec<ServerEntry>,
    /// The URL of the server chosen for the links the user copies (`api::set_link_server`).
    link_server: Option<String>,
    input: Entity<InputState>,
    adding: bool,
    detail: Option<Detail>,
    /// Counts openings and closings of the details, so that answers for a server no
    /// longer shown are dropped.
    selection: u64,
    /// The server whose registration is being changed.
    registering: Option<String>,
    notice: Option<Notice>,
    _subscriptions: Vec<Subscription>,
}

impl ServersView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr!("Server URL (e.g. https://community.example.com)"))
        });
        let subscriptions =
            vec![
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => this.add(window, cx),
                        // Add and the unencrypted warning follow the text.
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    }
                }),
            ];
        Self {
            servers: Vec::new(),
            link_server: None,
            input,
            adding: false,
            detail: None,
            selection: 0,
            registering: None,
            notice: None,
            _subscriptions: subscriptions,
        }
    }

    /// Read the server list again and show the list.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.close_detail(cx);
        self.notice = None;
        self.load_servers(cx);
    }

    fn load_servers(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move {
            let servers = api::list_servers(&state).await?;
            let link_server = api::get_link_server(&state).await?;
            node::error::CmdResult::Ok((servers, link_server))
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((servers, link_server)) => {
                        this.servers = dedupe(servers, |s| &s.url);
                        this.link_server = link_server;
                        // Whether a server is added decides with the profile's
                        // visibility whether Report shows.
                        crate::app::reload_reporting(cx);
                    }
                    Err(e) => this.show(tr!("Failed to load servers: {error}", error = e), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether the user has a choice of server for links: with one server there is none.
    fn offers_link_server(&self) -> bool {
        self.servers.len() > 1
    }

    /// Choose the server `url` for the links the user copies, or none with `None`.
    fn set_link_server(&mut self, url: Option<String>, cx: &mut Context<Self>) {
        let chosen = url.clone();
        let change = Node::global(cx)
            .call(move |state| async move { api::set_link_server(&state, chosen).await });
        cx.spawn(async move |this, cx| {
            let result = change.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.link_server = url,
                    Err(e) => this.show(tr!("Error: {error}", error = e), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show(&mut self, text: impl Into<SharedString>, error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            error,
        });
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.input.read(cx).value().trim().to_string();
        if url.is_empty() || self.adding {
            return;
        }
        if !is_server_url(&url) {
            self.show(
                tr!("Enter a server URL that starts with https:// or http://"),
                true,
            );
            cx.notify();
            return;
        }
        self.adding = true;
        self.notice = None;
        // Adding the server also registers with it, with the profile's visibility, unless
        // the profile is Private. A failed registration keeps the server in the list.
        let add = Node::global(cx).call(move |state| async move {
            let entry = api::add_server(&state, url).await?;
            let registered = api::register_with_profile_visibility(&state, entry.url.clone()).await;
            Ok((entry, registered))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = add.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.adding = false;
                match result {
                    Ok((entry, registered)) => {
                        let name = if entry.name.is_empty() {
                            entry.url
                        } else {
                            entry.name
                        };
                        match registered {
                            Ok(None) => this.show(tr!("Added {name}", name = name), false),
                            Ok(Some(visibility)) => this.show(
                                tr!(
                                    "Added {name} and registered ({visibility})",
                                    name = name,
                                    visibility = visibility_text(&visibility.to_string())
                                ),
                                false,
                            ),
                            Err(e) => this.show(
                                tr!(
                                    "Added {name}, but registering failed: {error}",
                                    name = name,
                                    error = e
                                ),
                                true,
                            ),
                        }
                        this.input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.load_servers(cx);
                    }
                    Err(e) => this.show(tr!("Error: {error}", error = e), true),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Remove the server `url` once the user confirms.
    fn remove(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let (remove, cancel) = (tr!("Remove"), tr!("Cancel"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Remove this server?"),
            Some(&tr!("This will not unregister you from it.")),
            &[remove.as_ref(), cancel.as_ref()],
            cx,
        );
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let target = url.clone();
            let result = node
                .call(move |state| async move { api::remove_server(&state, target).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        if this.detail.as_ref().is_some_and(|d| d.url == url) {
                            this.close_detail(cx);
                        }
                        this.load_servers(cx);
                    }
                    Err(e) => this.show(tr!("Error: {error}", error = e), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Escape (Back) on a server's details: back to the list. Returns whether they were
    /// shown.
    pub fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.detail.is_none() {
            return false;
        }
        self.close_detail(cx);
        true
    }

    fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.selection += 1;
        self.detail = None;
        cx.notify();
    }

    /// Show the details of the server `url`: its information first, then its recent
    /// posts and trending tags.
    fn select(&mut self, url: String, cx: &mut Context<Self>) {
        self.selection += 1;
        let selection = self.selection;
        self.notice = None;
        self.detail = Some(Detail {
            url: url.clone(),
            info: None,
            loading_info: true,
            feed: Vec::new(),
            trending: Vec::new(),
            loading_feed: true,
        });
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            let target = url.clone();
            let info = node
                .call(move |state| async move { api::refresh_server_info(&state, target).await })
                .await;
            let current = this.update(cx, |this, cx| {
                if this.selection != selection {
                    return false;
                }
                let detail = this.detail.as_mut().expect("selected above");
                detail.loading_info = false;
                match info {
                    Ok(info) => detail.info = Some(info),
                    Err(e) => {
                        this.show(tr!("Failed to fetch server info: {error}", error = e), true)
                    }
                }
                cx.notify();
                true
            });
            if !matches!(current, Ok(true)) {
                return;
            }
            let target = url.clone();
            let feed = node
                .call(move |state| async move {
                    api::server_get_feed(&state, target, Some(FEED_LIMIT), None).await
                })
                .await;
            let target = url.clone();
            let trending = node
                .call(move |state| async move {
                    api::server_get_trending(&state, target, Some(TRENDING_LIMIT)).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.selection != selection {
                    return;
                }
                let detail = this.detail.as_mut().expect("selected above");
                detail.loading_feed = false;
                match trending {
                    Ok(response) => detail.trending = dedupe(response.hashtags, |t| &t.tag),
                    Err(e) => log::warn!("fetching trending tags: {e}"),
                }
                match feed {
                    Ok(posts) => detail.feed = dedupe(posts, |p| &p.id),
                    Err(e) => {
                        this.show(tr!("Failed to fetch server feed: {error}", error = e), true)
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Register with the server `url` with `visibility`, or unregister when `None`.
    fn change_registration(
        &mut self,
        url: String,
        visibility: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        if self.registering.is_some() {
            return;
        }
        self.registering = Some(url.clone());
        self.notice = None;
        let change = Node::global(cx).call(move |state| async move {
            match visibility {
                Some(visibility) => api::register_with_server(&state, url, visibility.into()).await,
                None => api::unregister_from_server(&state, url).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = change.await;
            let _ = this.update(cx, |this, cx| {
                this.registering = None;
                match result {
                    Ok(()) => {
                        let done = if visibility.is_some() {
                            tr!("Registered")
                        } else {
                            tr!("Unregistered")
                        };
                        this.show(done, false);
                        this.load_servers(cx);
                    }
                    Err(e) => this.show(tr!("Error: {error}", error = e), true),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let text = self.input.read(cx).value().trim().to_string();
        let add = h_flex()
            .gap_2()
            .px_4()
            .py_2()
            .child(div().flex_1().child(Input::new(&self.input)))
            .child(
                Button::new("add-server")
                    .label(if self.adding {
                        SharedString::from("...")
                    } else {
                        tr!("Add")
                    })
                    .small()
                    .primary()
                    .disabled(text.is_empty() || self.adding)
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
            )
            .into_any_element();
        let mut rows = vec![add];
        if is_unencrypted(&text) {
            rows.push(
                div()
                    .id("unencrypted-warning")
                    .test_support()
                    .px_4()
                    .text_sm()
                    .text_color(theme.warning)
                    .child(tr!(
                        "This URL uses http: requests to the server and its responses are not \
                         encrypted."
                    ))
                    .into_any_element(),
            );
        }
        let (border, muted, warning, success) = (
            theme.border,
            theme.muted_foreground,
            theme.warning,
            theme.success,
        );
        let used_for_links = |server: &ServerEntry| {
            self.offers_link_server() && self.link_server.as_deref() == Some(server.url.as_str())
        };
        for (ix, server) in self.servers.iter().enumerate() {
            let named = !server.name.is_empty();
            let open = server.url.clone();
            let remove = server.url.clone();
            rows.push(
                h_flex()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        v_flex()
                            .id(SharedString::from(format!("server-open-{ix}")))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.select(open.clone(), cx)),
                            )
                            .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(
                                if named {
                                    server.name.clone()
                                } else {
                                    server.url.clone()
                                },
                            ))
                            .when(named, |this| {
                                this.child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(server.url.clone()),
                                )
                            })
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_xs()
                                    .when(is_unencrypted(&server.url), |this| {
                                        this.child(
                                            div().text_color(warning).child(tr!("Unencrypted")),
                                        )
                                    })
                                    .when(server.registered_at.is_some(), |this| {
                                        this.child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "server-registered-{ix}"
                                                )))
                                                .test_support()
                                                .text_color(success)
                                                .child(tr!(
                                                    "Registered ({visibility})",
                                                    visibility =
                                                        visibility_text(&server.visibility)
                                                )),
                                        )
                                    })
                                    .when(server.registered_at.is_none(), |this| {
                                        this.child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "server-unregistered-{ix}"
                                                )))
                                                .test_support()
                                                .text_color(muted)
                                                .child(tr!("Not registered")),
                                        )
                                    })
                                    .when(used_for_links(server), |this| {
                                        this.child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "server-links-{ix}"
                                                )))
                                                .test_support()
                                                .text_color(muted)
                                                .child(tr!("Used for links")),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("server-remove-{ix}")))
                            .label(tr!("Remove"))
                            .small()
                            .danger()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove(remove.clone(), window, cx)
                            })),
                    )
                    .into_any_element(),
            );
        }
        if self.servers.is_empty() {
            rows.push(
                div()
                    .p_4()
                    .text_color(muted)
                    .child(tr!(
                        "No servers added yet. Add a discovery server URL above to get started."
                    ))
                    .into_any_element(),
            );
        }
        rows
    }

    fn detail(&self, detail: &Detail, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, border, warning, link) = (
            theme.muted_foreground,
            theme.border,
            theme.warning,
            theme.link,
        );
        let server = self.servers.iter().find(|s| s.url == detail.url);
        let mut rows = vec![
            Button::new("server-back")
                .label(tr!("Back"))
                .ghost()
                .label_at_start(Size::Small)
                .self_start()
                .on_click(cx.listener(|this, _, _, cx| this.close_detail(cx)))
                .into_any_element(),
        ];
        let name = server
            .map(|s| s.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| detail.url.clone());
        rows.push(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .child(name)
                .into_any_element(),
        );
        if let Some(description) = server
            .map(|s| s.description.clone())
            .filter(|d| !d.is_empty())
        {
            rows.push(
                div()
                    .text_color(muted)
                    .child(description)
                    .into_any_element(),
            );
        }
        if is_unencrypted(&detail.url) {
            rows.push(
                div()
                    .text_sm()
                    .text_color(warning)
                    .child(tr!(
                        "Unencrypted connection (http): requests to this server and its \
                         responses can be read and changed in transit."
                    ))
                    .into_any_element(),
            );
        }
        if detail.loading_info {
            rows.push(
                div()
                    .text_color(muted)
                    .child(tr!("Loading..."))
                    .into_any_element(),
            );
        } else if let Some(info) = &detail.info {
            let stat = |value: String, label: &'static str| {
                v_flex()
                    .id(SharedString::from(format!(
                        "server-stat-{}",
                        label.to_lowercase()
                    )))
                    .test_support()
                    .items_center()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(value))
                    .child(div().text_xs().text_color(muted).child(text(label)))
            };
            rows.push(
                h_flex()
                    .id("server-stats")
                    .test_support()
                    .flex_wrap()
                    .gap_x_6()
                    .gap_y_2()
                    .child(stat(info.registered_users.to_string(), tr_key!("Users")))
                    .child(stat(info.total_posts.to_string(), tr_key!("Posts")))
                    .child(stat(info.version.clone(), tr_key!("Version")))
                    .child(stat(
                        if info.retention_days > 0 {
                            tr!("{days}d", days = info.retention_days).to_string()
                        } else {
                            tr!("Forever").to_string()
                        },
                        tr_key!("Retention"),
                    ))
                    .into_any_element(),
            );
            rows.push(self.registration(detail, server, info, cx));
        }
        if server.is_some() && self.offers_link_server() {
            rows.push(self.link_choice(detail, cx));
        }
        if !detail.trending.is_empty() {
            rows.push(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Trending"))
                    .into_any_element(),
            );
            rows.push(
                h_flex()
                    .id("server-trending")
                    .test_support()
                    .gap_2()
                    .flex_wrap()
                    .text_sm()
                    .children(
                        detail
                            .trending
                            .iter()
                            .map(|t| div().child(format!("#{} ({})", t.tag, t.post_count))),
                    )
                    .into_any_element(),
            );
        }
        if detail.loading_feed {
            rows.push(
                div()
                    .text_color(muted)
                    .child(tr!("Loading..."))
                    .into_any_element(),
            );
        } else if detail.feed.is_empty() {
            rows.push(
                div()
                    .id("server-feed-empty")
                    .test_support()
                    .text_color(muted)
                    .child(tr!("No posts on this server yet."))
                    .into_any_element(),
            );
        } else {
            rows.push(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Recent Posts"))
                    .into_any_element(),
            );
            let tz = TimeZone::system();
            for post in &detail.feed {
                let date = crate::util::local_date(post.timestamp, &tz)
                    .strftime("%b %-d, %Y")
                    .to_string();
                let author = post.author.clone();
                rows.push(
                    v_flex()
                        .id(SharedString::from(format!("server-post-{}", post.id)))
                        .test_support()
                        .gap_1()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "server-author-{}",
                                            post.id
                                        )))
                                        .test_support()
                                        .text_color(link)
                                        .cursor_pointer()
                                        .hover(|style| style.underline())
                                        .child(short_id(&post.author).to_string())
                                        .on_click(move |_, _, cx| open_profile(author.clone(), cx)),
                                )
                                .child(div().text_sm().text_color(muted).child(date)),
                        )
                        .child(div().child(post.content.clone()))
                        .into_any_element(),
                );
            }
        }
        rows
    }

    /// Registered with the visibility and Unregister, or the three visibilities to
    /// register with, or that registration is closed.
    fn registration(
        &self,
        detail: &Detail,
        server: Option<&ServerEntry>,
        info: &ServerInfo,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let busy = self.registering.as_deref() == Some(detail.url.as_str());
        if let Some(server) = server.filter(|s| s.registered_at.is_some()) {
            let url = detail.url.clone();
            return v_flex()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .id("registered-status")
                        .test_support()
                        .text_color(theme.success)
                        .child(tr!(
                            "Registered ({visibility})",
                            visibility = visibility_text(&server.visibility)
                        )),
                )
                .child(
                    Button::new("unregister")
                        .label(if busy {
                            SharedString::from("...")
                        } else {
                            tr!("Unregister")
                        })
                        .small()
                        .danger()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_registration(url.clone(), None, cx)
                        })),
                )
                .into_any_element();
        }
        if !info.registration_open {
            return div()
                .id("registration-closed")
                .test_support()
                .text_color(muted)
                .child(tr!("Registration closed"))
                .into_any_element();
        }
        let buttons = ["public", "listed", "private"].map(|visibility| {
            let url = detail.url.clone();
            let label = match visibility {
                "public" => tr!("Public"),
                "listed" => tr!("Listed"),
                _ => tr!("Private"),
            };
            let button = Button::new(SharedString::from(format!("register-{visibility}")))
                .label(if busy && visibility == "public" {
                    SharedString::from("...")
                } else {
                    label
                })
                .small()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change_registration(url.clone(), Some(visibility), cx)
                }));
            if visibility == "public" {
                button.primary()
            } else {
                button.outline()
            }
        });
        v_flex()
            .gap_2()
            .child(h_flex().gap_2().children(buttons))
            .child(div().text_xs().text_color(muted).child(tr!(
                "Public: profile and posts visible to all. Listed: profile visible, posts only \
                 to followers. Private: invisible on server."
            )))
            .into_any_element()
    }

    /// Whether the links the user copies name the pages of this server before those of the
    /// others, with a button to change it.
    fn link_choice(&self, detail: &Detail, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let chosen = self.link_server.as_deref() == Some(detail.url.as_str());
        let url = detail.url.clone();
        v_flex()
            .gap_2()
            .items_start()
            .child(
                Button::new("link-server")
                    .label(if chosen {
                        tr!("Stop using for links")
                    } else {
                        tr!("Use for links")
                    })
                    .small()
                    .outline()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_link_server((!chosen).then(|| url.clone()), cx)
                    })),
            )
            .child(
                div()
                    .id("link-server-note")
                    .test_support()
                    .text_xs()
                    .text_color(muted)
                    .child(if chosen {
                        tr!(
                            "The links you copy to posts and profiles lead to this server if it \
                             shows them, otherwise to another of your servers."
                        )
                    } else {
                        tr!(
                            "Make the links you copy to posts and profiles lead to this server \
                             if it shows them."
                        )
                    }),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub fn servers(&self) -> &[ServerEntry] {
        &self.servers
    }
}

impl Render for ServersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = match &self.detail {
            Some(detail) => {
                let rows = self.detail(detail, cx);
                vec![v_flex().gap_3().p_4().children(rows).into_any_element()]
            }
            None => self.list(cx),
        };
        let theme = cx.theme();
        let notice = self.notice.as_ref().map(|notice| {
            div()
                .id("servers-notice")
                .test_support()
                .px_4()
                .py_2()
                .text_sm()
                .text_color(if notice.error {
                    theme.danger
                } else {
                    theme.success
                })
                .child(notice.text.clone())
        });
        v_flex()
            .size_full()
            .child(
                div()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Discovery Servers")),
            )
            .children(notice)
            .child(
                div()
                    .id("servers-page")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(v_flex().children(rows)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use crate::test_server::{discovery, user};
    use gpui_kit::{AnyWindowHandle, TestAppContext};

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
    fn servers_are_added_registered_with_and_removed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let bea = TestNode::start_peer();
        node.set_profile("Tess");
        let post = bea.run(|state| async move {
            api::create_post(&state, api::NewPost::text("On the server")).await
        });
        let server = discovery(
            "Commons",
            vec![user(&bea.pubkey(), "Bea", None)],
            vec![post.clone()],
        );
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.servers().clone());

        // Discover links to the page while there is no server.
        click(window, "nav-discover", cx);
        wait_until(cx, |cx| shows(window, "open-servers", cx));
        click(window, "open-servers", cx);
        cx.run_until_parked();
        let notice = |cx: &mut TestAppContext| {
            view.read_with(cx, |view, _| {
                view.notice.as_ref().map(|n| n.text.to_string())
            })
        };
        let input = view.read_with(cx, |view, _| view.input.clone());
        let set = |text: &str, cx: &mut TestAppContext| {
            let text = text.to_string();
            act(window, cx, |window, cx| {
                input.update(cx, |input, cx| input.set_value(text, window, cx))
            });
        };
        set("ftp://example.com", cx);
        click(window, "add-server", cx);
        assert_eq!(
            notice(cx).as_deref(),
            Some("Enter a server URL that starts with https:// or http://")
        );
        assert!(!shows(window, "unencrypted-warning", cx));
        set(server.url(), cx);
        assert!(shows(window, "unencrypted-warning", cx));
        click(window, "add-server", cx);
        wait_until(cx, |cx| shows(window, "server-open-0", cx));
        // Adding the server registers with it with the Public visibility of the profile.
        assert_eq!(
            notice(cx).as_deref(),
            Some("Added Commons and registered (public)")
        );
        assert!(shows(window, "server-registered-0", cx));
        assert!(!shows(window, "server-unregistered-0", cx));
        let requests = server.requests();
        assert!(requests.iter().any(|r| r == "POST /api/v1/register"));
        assert!(requests.iter().any(|r| r == "PUT /api/v1/register"));
        let visibility = |cx: &mut TestAppContext| {
            view.read_with(cx, |view, _| view.servers()[0].visibility.clone())
        };
        assert_eq!(visibility(cx), "public");

        click(window, "server-open-0", cx);
        wait_until(cx, |cx| shows(window, "server-stats", cx));
        wait_until(cx, |cx| {
            shows(window, &format!("server-post-{}", post.id), cx)
        });
        assert!(shows(window, "server-trending", cx));

        click(window, "unregister", cx);
        wait_until(cx, |cx| shows(window, "register-public", cx));
        assert!(
            server
                .requests()
                .iter()
                .any(|r| r == "DELETE /api/v1/register")
        );

        click(window, "register-listed", cx);
        wait_until(cx, |cx| shows(window, "registered-status", cx));
        assert_eq!(notice(cx).as_deref(), Some("Registered"));
        assert_eq!(visibility(cx), "listed");

        click(window, "unregister", cx);
        wait_until(cx, |cx| shows(window, "register-public", cx));

        click(window, &format!("server-author-{}", post.id), cx);
        wait_until(cx, |cx| shows(window, "profile-name", cx));
        cx.update(crate::app::go_back);
        cx.run_until_parked();
        click(window, "server-back", cx);
        assert!(shows(window, "server-remove-0", cx));
        assert!(shows(window, "server-unregistered-0", cx));

        click(window, "server-remove-0", cx);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Remove");
        wait_until(cx, |cx| !shows(window, "server-open-0", cx));
        let stored = node.run(|state| async move { api::list_servers(&state).await });
        assert!(stored.is_empty());
    }

    /// Adding a server while the profile is Private does not register with it.
    #[gpui_kit::test]
    fn a_server_added_with_a_private_profile_is_not_registered_with(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.run(|state| async move {
            api::save_my_profile(
                &state,
                "Tess".into(),
                String::new(),
                None,
                None,
                "private".into(),
            )
            .await
        });
        let server = discovery("Commons", Vec::new(), Vec::new());
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.servers().clone());
        click(window, "nav-discover", cx);
        wait_until(cx, |cx| shows(window, "open-servers", cx));
        click(window, "open-servers", cx);
        cx.run_until_parked();
        let input = view.read_with(cx, |view, _| view.input.clone());
        let url = server.url().to_string();
        act(window, cx, |window, cx| {
            input.update(cx, |input, cx| input.set_value(url, window, cx))
        });
        click(window, "add-server", cx);
        wait_until(cx, |cx| shows(window, "server-open-0", cx));
        let notice = view.read_with(cx, |view, _| {
            view.notice.as_ref().map(|n| n.text.to_string())
        });
        assert_eq!(notice.as_deref(), Some("Added Commons"));
        assert!(shows(window, "server-unregistered-0", cx));
        assert!(
            !server
                .requests()
                .iter()
                .any(|r| r.ends_with("/api/v1/register"))
        );
    }

    /// With two servers that show a post, the link to it names the one chosen for links,
    /// and only that one is asked.
    #[gpui_kit::test]
    fn a_server_is_chosen_for_the_links_copied(cx: &mut TestAppContext) {
        use crate::test_server::{TestServer, discovery_with_pages};

        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let bea = protocol::test_util::pk("bea");
        let id = protocol::Id::from_bytes([7; protocol::Id::LEN]);
        let path = protocol::links::post_page_path(&bea, &id);
        let shown = || discovery_with_pages("Server", Vec::new(), Vec::new(), vec![path.clone()]);
        let (one, other) = (shown(), shown());
        let add = one.url().to_string();
        node.run(move |state| async move { api::add_server(&state, add).await });
        let link = |node: &TestNode| {
            let (author, id) = (bea.clone(), id.clone());
            node.run(move |state| async move { api::web_link_to_post(&state, author, id).await })
        };
        let asked = |server: &TestServer| {
            let request = format!("HEAD {path}");
            server.requests().iter().filter(|r| **r == request).count()
        };

        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.servers().clone());
        cx.update(crate::app::open_servers);
        wait_until(cx, |cx| shows(window, "server-open-0", cx));
        // One server leaves nothing to choose.
        click(window, "server-open-0", cx);
        wait_until(cx, |cx| shows(window, "server-stats", cx));
        assert!(!shows(window, "link-server", cx));
        click(window, "server-back", cx);

        let add = other.url().to_string();
        node.run(move |state| async move { api::add_server(&state, add).await });
        view.update(cx, |view, cx| view.open(cx));
        wait_until(cx, |cx| shows(window, "server-open-1", cx));
        // The list is the order in which the servers are asked: its first is named.
        let listed = view.read_with(cx, |view, _| {
            view.servers()
                .iter()
                .map(|s| s.url.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(link(&node), Some(format!("{}{path}", listed[0])));
        let (first, second) = if listed[0] == one.url() {
            (&one, &other)
        } else {
            (&other, &one)
        };

        // Chosen for links, the second server is named, and the first is not asked.
        click(window, "server-open-1", cx);
        wait_until(cx, |cx| shows(window, "link-server", cx));
        click(window, "link-server", cx);
        let chosen =
            |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.link_server.clone());
        wait_until(cx, |cx| chosen(cx).is_some());
        assert_eq!(chosen(cx).as_deref(), Some(second.url()));
        let before = asked(first);
        assert_eq!(link(&node), Some(format!("{}{path}", second.url())));
        assert_eq!(asked(first), before);
        click(window, "server-back", cx);
        assert!(shows(window, "server-links-1", cx));
        assert!(!shows(window, "server-links-0", cx));

        // So are the user's own posts, once registered with both, without asking.
        for server in [first, second] {
            let url = server.url().to_string();
            node.run(move |state| async move {
                api::register_with_server(&state, url, "public".to_string()).await
            });
        }
        let tess = node.pubkey();
        let own = protocol::links::post_page_path(&tess, &id);
        let own_link = |node: &TestNode| {
            let (author, id) = (tess.clone(), id.clone());
            node.run(move |state| async move { api::web_link_to_post(&state, author, id).await })
        };
        assert_eq!(own_link(&node), Some(format!("{}{own}", second.url())));

        // The same button takes the choice back.
        click(window, "server-open-1", cx);
        wait_until(cx, |cx| shows(window, "link-server", cx));
        click(window, "link-server", cx);
        wait_until(cx, |cx| chosen(cx).is_none());
        assert_eq!(link(&node), Some(format!("{}{path}", first.url())));
        assert_eq!(own_link(&node), Some(format!("{}{own}", first.url())));

        // A chosen server that is removed is chosen no longer, also if it is added again.
        click(window, "link-server", cx);
        wait_until(cx, |cx| chosen(cx).is_some());
        let url = second.url().to_string();
        let again = url.clone();
        node.run(move |state| async move { api::remove_server(&state, url).await });
        node.run(move |state| async move { api::add_server(&state, again).await });
        let stored = node.run(|state| async move { api::get_link_server(&state).await });
        assert_eq!(stored, None);
    }

    /// In a phone-width window, a server's numbers, with a version that is a commit's date
    /// and hash, each end inside the window.
    #[gpui_kit::test]
    fn a_narrow_window_fits_the_server_numbers(cx: &mut TestAppContext) {
        use crate::app::tests::open_sized;
        use gpui_kit::test::TestWindowExt;
        use gpui_kit::{px, size};
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let server = discovery("Commons", Vec::new(), Vec::new());
        let width = px(360.);
        let (window, app) = open_sized(cx, node.take_events(), size(width, px(800.)));
        let view = app.read_with(cx, |app, _| app.servers().clone());
        click(window, "nav-discover", cx);
        wait_until(cx, |cx| shows(window, "open-servers", cx));
        click(window, "open-servers", cx);
        cx.run_until_parked();
        let input = view.read_with(cx, |view, _| view.input.clone());
        let url = server.url().to_string();
        act(window, cx, |window, cx| {
            input.update(cx, |input, cx| input.set_value(url, window, cx))
        });
        click(window, "add-server", cx);
        wait_until(cx, |cx| shows(window, "server-open-0", cx));
        click(window, "server-open-0", cx);
        wait_until(cx, |cx| shows(window, "server-stat-version", cx));
        let ids = ["users", "posts", "version", "retention"]
            .map(|stat| SharedString::from(format!("server-stat-{stat}")));
        let bounds = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                ids.clone().map(|id| window.find(id).bounds())
            })
            .expect("app window");
        for (id, bounds) in ids.iter().zip(bounds) {
            assert!(bounds.right() <= width, "{id}: {bounds:?}");
        }
    }
}
