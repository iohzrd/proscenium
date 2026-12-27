//! The Activity page: mentions, likes, replies, quotes, new followers and follow
//! requests, newest first, with filters by kind. Notifications not yet read when they
//! were loaded are marked out.

use crate::app::open_profile;
use crate::bridge::Node;
use crate::cache::Cache;
use crate::clock::{date_time_tooltip, time_ago};
use crate::post::{CardActions, avatar, post_card};
use crate::post_list::load_related;
use crate::scale::ScaledAvatar;
use crate::translate::{tr, tr_key};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Entity, FontWeight, IntoElement, ListAlignment, ListState,
    ParentElement, Render, SharedString, Styled, Subscription, TestSupportExt, Window, div, list,
    prelude::*, px,
};
use node::api;
use node::error::CmdResult;
use node::types::Notification;
use protocol::{Id, Post};
use std::collections::{HashMap, HashSet};

const PAGE_SIZE: usize = 30;
/// Most notifications one refresh reads again.
const REFRESH_MAX: usize = 90;

/// The filters, by the kind they show, with their labels; `None` shows every kind.
const FILTERS: [(Option<&str>, &str); 7] = [
    (None, tr_key!("All")),
    (Some("mention"), tr_key!("Mentions")),
    (Some("like"), tr_key!("Likes")),
    (Some("reply"), tr_key!("Replies")),
    (Some("quote"), tr_key!("Quotes")),
    (Some("follower"), tr_key!("Followers")),
    (Some("follow_request"), tr_key!("Requests")),
];

/// What a notification of `kind` says its actor did.
fn label(kind: &str) -> SharedString {
    match kind {
        "mention" => tr!("mentioned you"),
        "like" => tr!("liked your post"),
        "reply" => tr!("replied to your post"),
        "quote" => tr!("quoted your post"),
        "follower" => tr!("started following you"),
        "follow_request" => tr!("requested to follow you"),
        _ => "".into(),
    }
}

/// The post a notification shows: the liked post for a like, otherwise the post that
/// mentions, replies or quotes.
fn shown_post(notification: &Notification) -> Option<&Id> {
    match notification.kind.as_str() {
        "like" => notification.target_post_id.as_ref(),
        _ => notification.post_id.as_ref(),
    }
}

/// Notifications, newest first, and the posts they show.
type Page = (Vec<Notification>, Vec<Post>);

pub struct ActivityView {
    cache: Entity<Cache>,
    /// Every loaded notification, newest first.
    notifications: Vec<Notification>,
    /// The posts the notifications show, `None` when storage does not have one.
    posts: HashMap<Id, Option<Post>>,
    filter: Option<&'static str>,
    /// One entry for each shown notification, and one at the end while older ones can be
    /// loaded: rendering it asks for the next page.
    list: ListState,
    /// The ids of the shown notifications in the order of `list`, then `None` for the
    /// loading entry.
    entries: Vec<Option<Id>>,
    /// The first page arrived.
    loaded: bool,
    error: Option<SharedString>,
    loading_more: bool,
    exhausted: bool,
    refreshing: bool,
    /// A refresh was asked for while one was running.
    refresh_again: bool,
    /// Counts reloads, so that pages requested before one are dropped.
    generation: u64,
    unread: u32,
    /// Counts requests for the unread count, so that an answer to an older one is
    /// dropped.
    unread_requests: u64,
    shown: bool,
    window_active: bool,
    _subscriptions: Vec<Subscription>,
}

impl ActivityView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                this.mark_read(cx);
            }),
        ];
        let mut this = Self {
            cache,
            notifications: Vec::new(),
            posts: HashMap::new(),
            filter: None,
            list: ListState::new(0, ListAlignment::Top, px(1000.)),
            entries: Vec::new(),
            loaded: false,
            error: None,
            loading_more: false,
            exhausted: false,
            refreshing: false,
            refresh_again: false,
            generation: 0,
            unread: 0,
            unread_requests: 0,
            shown: false,
            window_active: window.is_window_active(),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this.load_unread(cx);
        this
    }

    /// The number of unread notifications, for the badge on the Activity button.
    pub fn unread(&self) -> u32 {
        self.unread
    }

    /// Whether the app shows the Activity page.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        self.mark_read(cx);
    }

    /// A notification was stored: show it and count it.
    pub fn on_notification(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        self.load_unread(cx);
    }

    /// The user deleted their post `id`.
    pub fn post_deleted(&mut self, id: &Id, cx: &mut Context<Self>) {
        if let Some(post) = self.posts.get_mut(id) {
            *post = None;
            cx.notify();
        }
    }

    fn load_unread(&mut self, cx: &mut Context<Self>) {
        self.unread_requests += 1;
        let request = self.unread_requests;
        let count = Node::global(cx)
            .call(|state| async move { api::get_unread_notification_count(&state).await });
        cx.spawn(async move |this, cx| match count.await {
            Ok(count) => {
                let _ = this.update(cx, |this, cx| {
                    if this.unread_requests == request {
                        this.unread = count;
                        cx.notify();
                    }
                });
            }
            Err(e) => log::warn!("counting unread notifications: {e}"),
        })
        .detach();
    }

    /// While the page is on screen in the active window, mark every notification read.
    /// The loaded ones keep showing which were unread until they are read again.
    fn mark_read(&mut self, cx: &mut Context<Self>) {
        if !self.shown || !self.window_active || !self.loaded {
            return;
        }
        crate::notifications::mentions_read(cx);
        let mark = Node::global(cx)
            .call(|state| async move { api::mark_notifications_read(&state).await });
        cx.spawn(async move |this, cx| {
            if let Err(e) = mark.await {
                log::warn!("marking notifications read: {e}");
                return;
            }
            let _ = this.update(cx, |this, cx| this.load_unread(cx));
        })
        .detach();
    }

    /// Read the newest notifications, as many as are loaded up to `REFRESH_MAX`, with the
    /// posts they show, and make the start of the list match them. A refresh asked for
    /// while one runs runs once more after it.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            self.refresh_again = true;
            return;
        }
        self.refreshing = true;
        let limit = self.notifications.len().clamp(PAGE_SIZE, REFRESH_MAX);
        let fetch = self.fetch(None, limit, cx);
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                if this.generation == generation {
                    match result {
                        Ok(page) => {
                            this.merge_head(page, limit, cx);
                            this.loaded = true;
                            this.error = None;
                            this.mark_read(cx);
                        }
                        Err(e) => {
                            log::warn!("loading notifications: {e}");
                            this.error = Some(tr!("Failed to load notifications"));
                        }
                    }
                    cx.notify();
                }
                if std::mem::take(&mut this.refresh_again) {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Load the notifications again from the newest, as after a failed first load.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.notifications.clear();
        self.loaded = false;
        self.error = None;
        self.loading_more = false;
        self.exhausted = false;
        self.refreshing = false;
        self.refresh_again = false;
        self.update_list(true);
        self.refresh(cx);
        cx.notify();
    }

    /// Up to `limit` notifications, after `before` if given, with the posts they show
    /// that are not loaded yet or were not stored when last looked up.
    fn fetch(
        &self,
        before: Option<(u64, Id)>,
        limit: usize,
        cx: &App,
    ) -> impl Future<Output = CmdResult<Page>> + use<> {
        let known: HashSet<Id> = self
            .posts
            .iter()
            .filter(|(_, post)| post.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        Node::global(cx).call(move |state| async move {
            let (before, before_id) = before.unzip();
            let notifications =
                api::get_notifications(&state, Some(limit), before, before_id).await?;
            let ids: HashSet<&Id> = notifications
                .iter()
                .filter_map(shown_post)
                .filter(|id| !known.contains(*id))
                .collect();
            let mut posts = Vec::new();
            for id in ids {
                match api::get_post(&state, id.clone()).await {
                    Ok(Some(post)) => posts.push(post),
                    Ok(None) => {}
                    Err(e) => log::warn!("loading post {id}: {e}"),
                }
            }
            Ok((notifications, posts))
        })
    }

    /// Keep the posts and the actors' profiles of `notifications` and load what the
    /// posts refer to.
    fn take_page(&mut self, (notifications, posts): Page, cx: &mut Context<Self>) {
        for notification in &notifications {
            if let Some(id) = shown_post(notification) {
                self.posts.entry(id.clone()).or_insert(None);
            }
        }
        load_related(&posts, &self.cache, cx);
        for post in posts {
            self.posts.insert(post.id.clone(), Some(post));
        }
        let actors = notifications.iter().map(|n| n.actor.clone());
        self.cache
            .update(cx, |cache, cx| cache.load_profiles(actors, cx));
    }

    /// Make the start of the list match the notifications of `page`, the newest `limit`:
    /// the loaded ones in their range are replaced by them, and older ones stay unless
    /// the page holds every notification.
    fn merge_head(&mut self, page: Page, limit: usize, cx: &mut Context<Self>) {
        let fresh: Vec<Notification> = page.0.clone();
        self.take_page(page, cx);
        let every = fresh.len() < limit;
        if every {
            self.exhausted = true;
        }
        let ids: HashSet<&Id> = fresh.iter().map(|n| &n.id).collect();
        let last = fresh.last().map(|n| (n.timestamp, n.id.clone()));
        let rest: Vec<Notification> = match last.filter(|_| !every) {
            Some(last) => self
                .notifications
                .drain(..)
                .filter(|n| !ids.contains(&n.id) && (n.timestamp, &n.id) < (last.0, &last.1))
                .collect(),
            None => Vec::new(),
        };
        self.notifications = fresh.into_iter().chain(rest).collect();
        self.update_list(false);
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading_more || self.exhausted || self.error.is_some() {
            return;
        }
        let Some(last) = self.notifications.last() else {
            return;
        };
        self.loading_more = true;
        let cursor = (last.timestamp, last.id.clone());
        let fetch = self.fetch(Some(cursor.clone()), PAGE_SIZE, cx);
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading_more = false;
                // A refresh replaced the last row: this page may no longer follow it.
                if this.notifications.last().map(|n| (n.timestamp, &n.id))
                    != Some((cursor.0, &cursor.1))
                {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(page) => {
                        let known: HashSet<Id> =
                            this.notifications.iter().map(|n| n.id.clone()).collect();
                        let count = page.0.len();
                        let added: Vec<Notification> = page
                            .0
                            .iter()
                            .filter(|n| !known.contains(&n.id))
                            .cloned()
                            .collect();
                        this.exhausted = added.is_empty() || count < PAGE_SIZE;
                        this.take_page(page, cx);
                        this.notifications.extend(added);
                        this.update_list(false);
                    }
                    Err(e) => {
                        log::warn!("loading older notifications: {e}");
                        this.error = Some(tr!("Failed to load more notifications"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_filter(&mut self, filter: Option<&'static str>, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            self.update_list(true);
            cx.notify();
        }
    }

    fn filtered(&self) -> impl Iterator<Item = &Notification> {
        self.notifications
            .iter()
            .filter(|n| self.filter.is_none_or(|kind| n.kind == kind))
    }

    /// Bring the list entries in line with the shown notifications, and the loading
    /// entry at the end with whether older notifications can be loaded. Unchanged
    /// entries at the start and the end keep their place and measurements; with
    /// `restart` the list starts again at its top.
    fn update_list(&mut self, restart: bool) {
        let mut entries: Vec<Option<Id>> = self.filtered().map(|n| Some(n.id.clone())).collect();
        if self.has_more() {
            entries.push(None);
        }
        if restart {
            self.list.reset(entries.len());
        } else {
            let old = &self.entries;
            let same_start = old.iter().zip(&entries).take_while(|(a, b)| a == b).count();
            let same_end = old
                .iter()
                .rev()
                .zip(entries.iter().rev())
                .take_while(|(a, b)| a == b)
                .count()
                .min(old.len().min(entries.len()) - same_start);
            self.list.splice(
                same_start..old.len() - same_end,
                entries.len() - same_start - same_end,
            );
        }
        self.entries = entries;
    }

    fn has_more(&self) -> bool {
        !self.exhausted && !self.notifications.is_empty()
    }

    /// The ids of the posts shown on screen and around it, whose engagement is loaded
    /// again after events (as `PostList::shown_ids`).
    pub fn shown_post_ids(&self) -> Vec<Id> {
        use crate::post_list::{SHOWN_AROUND, SHOWN_POSTS};
        let top = self.list.logical_scroll_top().item_ix;
        let start = top.saturating_sub(SHOWN_AROUND);
        let end = (top + SHOWN_POSTS + SHOWN_AROUND).min(self.entries.len());
        self.entries
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .flatten()
            .filter_map(|id| self.notifications.iter().find(|n| n.id == *id))
            .filter_map(shown_post)
            .filter_map(|id| self.posts.get(id).cloned().flatten())
            .flat_map(|post| std::iter::once(post.id).chain(post.quote_of))
            .collect()
    }

    fn row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(notification) = self
            .entries
            .get(ix)
            .and_then(Option::as_ref)
            .and_then(|id| self.notifications.iter().find(|n| n.id == id))
        else {
            // The loading entry is in layout: ask for the next page.
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| this.load_more(cx));
            });
            let theme = cx.theme();
            return div()
                .id("notifications-more")
                .test_support()
                .p_4()
                .text_sm()
                .text_color(theme.muted_foreground)
                .map(|row| match self.error.clone() {
                    // Paging stops at a failed page until it is asked for again.
                    Some(error) => row.child(
                        h_flex().gap_2().items_center().child(error).child(
                            Button::new("retry-more-notifications")
                                .label(tr!("Retry"))
                                .small()
                                .outline()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    this.load_more(cx);
                                    cx.notify();
                                })),
                        ),
                    ),
                    None => row.child(tr!("Loading...")),
                })
                .into_any_element();
        };
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let own = Node::global(cx).pubkey().clone();
        let nid = &notification.id;
        let name = if notification.actor == own {
            tr!("You")
        } else {
            cache.display_name(&notification.actor)
        };
        let actor = {
            let target = notification.actor.clone();
            h_flex()
                .id(SharedString::from(format!("actor-{nid}")))
                .test_support()
                .gap_2()
                .items_center()
                .min_w_0()
                .cursor_pointer()
                .on_click(move |_, _, cx| open_profile(target.clone(), cx))
                .child(
                    avatar(cache, &notification.actor)
                        .scaled(Size::Small)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.link)
                        .child(name),
                )
        };
        let header = h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .px_4()
            .child(actor)
            .child(
                div()
                    .id(SharedString::from(format!("label-{nid}")))
                    .test_support()
                    .text_color(theme.muted_foreground)
                    .child(label(&notification.kind)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("notification-time-{nid}")))
                    .test_support()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .tooltip(date_time_tooltip(notification.timestamp))
                    .child(time_ago(notification.timestamp, cx)),
            );
        let link = |id: String, text: SharedString, open: Box<dyn Fn(&mut App)>| {
            div()
                .id(SharedString::from(id))
                .test_support()
                .px_4()
                .text_sm()
                .text_color(theme.link)
                .cursor_pointer()
                .hover(|style| style.underline())
                .child(text)
                .on_click(move |_, _, cx| open(cx))
                .into_any_element()
        };
        let mut body_is_card = false;
        let body = match notification.kind.as_str() {
            "follower" => {
                let actor = notification.actor.clone();
                link(
                    format!("view-profile-{nid}"),
                    tr!("View profile"),
                    Box::new(move |cx| open_profile(actor.clone(), cx)),
                )
            }
            "follow_request" => link(
                format!("review-request-{nid}"),
                tr!("Review in Requests"),
                Box::new(crate::app::open_follow_requests),
            ),
            _ => match shown_post(notification).and_then(|id| self.posts.get(id)) {
                Some(Some(post)) => {
                    body_is_card = true;
                    post_card(
                        post,
                        &[],
                        &self.cache,
                        CardActions {
                            reply: None,
                            quote: None,
                        },
                        true,
                        true,
                        cx,
                    )
                    .into_any_element()
                }
                Some(None) | None => div()
                    .id(SharedString::from(format!("unavailable-{nid}")))
                    .test_support()
                    .px_4()
                    .text_sm()
                    .italic()
                    .text_color(theme.muted_foreground)
                    .child(tr!("Post no longer available"))
                    .into_any_element(),
            },
        };
        // A post card ends with its own border. The list lays out a row at the width of its
        // content unless the row sets one.
        let card = body_is_card;
        div()
            .id(SharedString::from(format!("notification-{nid}")))
            .test_support()
            .flex()
            .w_full()
            .when(!card, |row| row.border_b_1().border_color(theme.border))
            .when(!notification.read, |row| {
                row.child(
                    div()
                        .id(SharedString::from(format!("unread-{nid}")))
                        .test_support()
                        .w(px(3.))
                        .flex_none()
                        .bg(theme.primary),
                )
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .pt_3()
                    .when(!card, |column| column.pb_3())
                    .child(header)
                    .child(body),
            )
            .into_any_element()
    }

    /// The text shown when no notification passes the filter.
    fn empty_text(&self) -> (SharedString, Option<SharedString>) {
        if self.filter.is_none() {
            (
                tr!("No notifications yet."),
                Some(tr!(
                    "Mentions, likes, replies, quotes, new followers, and follow requests will \
                     appear here."
                )),
            )
        } else if self.has_more() {
            (
                tr!("No notifications of this type in the loaded range."),
                None,
            )
        } else {
            (tr!("No notifications of this type."), None)
        }
    }

    #[cfg(test)]
    pub fn notifications(&self) -> &[Notification] {
        &self.notifications
    }
}

impl Render for ActivityView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = div()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .font_weight(FontWeight::SEMIBOLD)
            .child(tr!("Notifications"));
        let filters = h_flex()
            .gap_1()
            .px_4()
            .py_2()
            .flex_wrap()
            .children(FILTERS.iter().map(|&(kind, text)| {
                let button = Button::new(SharedString::from(format!(
                    "filter-{}",
                    kind.unwrap_or("all")
                )))
                .label(crate::translate::text(text))
                .small()
                .on_click(cx.listener(move |this, _, _, cx| this.select_filter(kind, cx)));
                if self.filter == kind {
                    button.primary()
                } else {
                    button.ghost()
                }
            }));
        let muted = theme.muted_foreground;
        let body = if !self.loaded {
            match self.error.clone() {
                Some(error) => v_flex()
                    .p_4()
                    .gap_2()
                    .items_start()
                    .child(div().text_color(theme.danger).child(error))
                    .child(
                        Button::new("retry-notifications")
                            .label(tr!("Retry"))
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                    )
                    .into_any_element(),
                None => div()
                    .p_4()
                    .text_color(muted)
                    .child(tr!("Loading notifications..."))
                    .into_any_element(),
            }
        } else if self.entries.is_empty() {
            let (text, hint) = self.empty_text();
            v_flex()
                .id("notifications-empty")
                .test_support()
                .p_4()
                .gap_1()
                .text_color(muted)
                .child(text)
                .children(hint.map(|hint| div().text_sm().child(hint)))
                .into_any_element()
        } else {
            let empty = (self.entries.first() == Some(&None)).then(|| {
                let (text, _) = self.empty_text();
                div()
                    .id("notifications-empty")
                    .test_support()
                    .p_4()
                    .text_color(muted)
                    .child(text)
            });
            v_flex()
                .flex_1()
                .min_h_0()
                .children(empty)
                .child(
                    div()
                        .id("notifications")
                        .test_support()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(
                            list(
                                self.list.clone(),
                                cx.processor(|this, ix, _, cx| this.row(ix, cx)),
                            )
                            .size_full(),
                        )
                        .vertical_scrollbar(&self.list),
                )
                .into_any_element()
        };
        v_flex()
            .size_full()
            .child(header)
            .child(filters)
            .when_some(self.error.clone().filter(|_| self.loaded), |this, error| {
                this.child(div().px_4().text_sm().text_color(theme.danger).child(error))
            })
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, TestAppContext};

    /// The notifications stored by `node`, newest first.
    fn stored(node: &TestNode) -> Vec<Notification> {
        node.run(|state| async move { api::get_notifications(&state, Some(200), None, None).await })
    }

    /// The stored notification of `kind`, once there is one.
    fn wait_for(cx: &mut TestAppContext, node: &TestNode, kind: &str) -> Notification {
        let mut found = None;
        wait_until(cx, |_| {
            found = stored(node).into_iter().find(|n| n.kind == kind);
            found.is_some()
        });
        found.expect("found above")
    }

    /// Whether the row of `notification` shows the element `id`.
    fn row_shows(
        window: AnyWindowHandle,
        notification: &Notification,
        id: &str,
        cx: &mut TestAppContext,
    ) -> bool {
        let row = SharedString::from(format!("notification-{}", notification.id));
        let id = SharedString::from(id.to_string());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            if window.try_find(row.clone()).is_none() {
                return false;
            }
            window.within(row).try_find(id).is_some()
        })
        .expect("app window")
    }

    #[gpui_kit::test]
    fn what_peers_did_shows_and_is_read_once_seen(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let post = node.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Tess")).await
        });
        let (tess, bea) = (node.pubkey(), peer.pubkey());
        let tess_ = tess.clone();
        peer.run(move |state| async move { api::sync_posts(&state, tess_).await });
        let (id, author) = (post.id.clone(), tess.clone());
        peer.run(move |state| async move { api::like_post(&state, id, author).await });
        let (id, author) = (post.id.clone(), tess.clone());
        let reply = peer.run(move |state| async move {
            api::create_post(
                &state,
                api::NewPost {
                    content: "Nice".into(),
                    reply_to: Some(id),
                    reply_to_author: Some(author),
                    ..Default::default()
                },
            )
            .await
        });
        let mention = format!("Hello @{tess}");
        peer.run(move |state| async move {
            api::create_post(&state, api::NewPost::text(mention)).await
        });
        let bea_ = bea.clone();
        node.run(move |state| async move { api::sync_posts(&state, bea_).await });
        let like = wait_for(cx, &node, "like");
        let replied = wait_for(cx, &node, "reply");
        let mentioned = wait_for(cx, &node, "mention");

        let (window, app) = open(cx, node.take_events());
        let activity = app.read_with(cx, |app, _| app.activity().clone());
        let unread = |cx: &mut TestAppContext| activity.read_with(cx, |a, _| a.unread());
        let total = stored(&node).len() as u32;
        wait_until(cx, |cx| unread(cx) == total);

        click(window, "nav-activity", cx);
        wait_until(cx, |cx| shows(window, &format!("label-{}", like.id), cx));
        assert!(row_shows(window, &like, &format!("text-{}", post.id), cx));
        assert!(row_shows(
            window,
            &replied,
            &format!("text-{}", reply.id),
            cx
        ));
        assert!(row_shows(
            window,
            &mentioned,
            &format!("unread-{}", mentioned.id),
            cx
        ));
        // The card shows no Reply, and its menu no Quote.
        assert!(!row_shows(window, &like, &format!("reply-{}", post.id), cx));
        click(window, &format!("more-{}", post.id), cx);
        cx.run_until_parked();
        assert!(shows(window, &format!("link-{}", post.id), cx));
        assert!(!shows(window, &format!("quote-{}", post.id), cx));
        click(window, &format!("more-{}", post.id), cx);
        cx.run_until_parked();

        // The window is not active, so nothing is read yet.
        cx.run_until_parked();
        assert_eq!(unread(cx), total);
        cx.update_window(window, |_, window, _| window.activate_window())
            .expect("app window");
        wait_until(cx, |cx| unread(cx) == 0);
        assert!(row_shows(window, &like, &format!("unread-{}", like.id), cx));

        click(window, "filter-like", cx);
        cx.run_until_parked();
        assert!(shows(window, &format!("notification-{}", like.id), cx));
        assert!(!shows(window, &format!("notification-{}", replied.id), cx));
        click(window, "filter-follow_request", cx);
        cx.run_until_parked();
        assert!(shows(window, "notifications-empty", cx));
        click(window, "filter-all", cx);
        cx.run_until_parked();
        assert!(shows(window, &format!("notification-{}", replied.id), cx));

        // A notification arriving while the page is seen shows and is read.
        let (id, author) = (post.id.clone(), tess.clone());
        peer.run(move |state| async move {
            api::create_post(
                &state,
                api::NewPost {
                    content: "Look".into(),
                    quote_of: Some(id),
                    quote_of_author: Some(author),
                    ..Default::default()
                },
            )
            .await
        });
        let quoted = wait_for(cx, &node, "quote");
        wait_until(cx, |cx| {
            shows(window, &format!("notification-{}", quoted.id), cx)
        });
        wait_until(cx, |cx| unread(cx) == 0);

        // Deleting the liked post leaves the like without its post.
        let id = post.id.clone();
        node.run(move |state| async move { api::delete_post(&state, id).await });
        cx.update(|cx| crate::app::post_deleted(post.id.clone(), cx));
        cx.run_until_parked();
        assert!(row_shows(
            window,
            &like,
            &format!("unavailable-{}", like.id),
            cx
        ));

        click(window, &format!("actor-{}", like.id), cx);
        wait_until(cx, |cx| shows(window, "profile-name", cx));
        app.read_with(cx, |app, cx| {
            let shown = app.profile().map(|p| p.read(cx).pubkey().clone());
            assert_eq!(shown, Some(bea));
        });
    }

    #[gpui_kit::test]
    fn older_notifications_load_as_the_list_reaches_its_end(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let tess = node.pubkey();
        let likes = PAGE_SIZE + 10;
        let mut posts = Vec::new();
        for n in 0..likes {
            posts.push(node.run(move |state| async move {
                api::create_post(&state, api::NewPost::text(format!("Post {n}"))).await
            }));
        }
        let tess_ = tess.clone();
        peer.run(move |state| async move { api::sync_posts(&state, tess_).await });
        for post in &posts {
            let (id, author) = (post.id.clone(), tess.clone());
            peer.run(move |state| async move { api::like_post(&state, id, author).await });
        }
        let count = |node: &TestNode| stored(node).iter().filter(|n| n.kind == "like").count();
        wait_until(cx, |_| count(&node) == likes);
        let total = stored(&node).len();

        let (window, app) = open(cx, node.take_events());
        let activity = app.read_with(cx, |app, _| app.activity().clone());
        let loaded =
            |cx: &mut TestAppContext| activity.read_with(cx, |a, _| a.notifications().len());
        click(window, "nav-activity", cx);
        wait_until(cx, |cx| loaded(cx) >= PAGE_SIZE);
        assert!(!activity.read_with(cx, |a, _| a.exhausted));

        // No mention is loaded, so the loading entry is in view and pages load until
        // every notification is.
        click(window, "filter-mention", cx);
        wait_until(cx, |cx| loaded(cx) == total);
        wait_until(cx, |cx| activity.read_with(cx, |a, _| a.exhausted));
        assert!(shows(window, "notifications-empty", cx));
        assert!(!shows(window, "notifications-more", cx));

        // A new notification goes on top of every loaded one.
        let mention = format!("Hello @{tess}");
        peer.run(move |state| async move {
            api::create_post(&state, api::NewPost::text(mention)).await
        });
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        let mentioned = wait_for(cx, &node, "mention");
        wait_until(cx, |cx| {
            shows(window, &format!("notification-{}", mentioned.id), cx)
        });
        activity.read_with(cx, |a, _| {
            assert_eq!(a.notifications().len(), total + 1);
            assert_eq!(a.notifications()[0].id, mentioned.id);
        });
    }

    /// In a phone-width window, a row is as wide as the list: a short row's border spans
    /// the window, and a long post's text wraps inside it.
    #[gpui_kit::test]
    fn a_narrow_window_wraps_a_mentioning_post(cx: &mut TestAppContext) {
        use crate::app::tests::open_sized;
        use gpui_kit::{px, size};
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let (tess, bea) = (node.pubkey(), peer.pubkey());
        let text = format!(
            "Hey @{tess}, does this mention link to your profile? It is long enough to wrap \
             onto several lines at phone width."
        );
        let post = peer.run(move |state| async move {
            api::create_post(&state, api::NewPost::text(text)).await
        });
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        let mentioned = wait_for(cx, &node, "mention");
        let followed = wait_for(cx, &node, "follower");

        let width = px(400.);
        let (window, _app) = open_sized(cx, node.take_events(), size(width, px(800.)));
        click(window, "nav-activity", cx);
        let text = SharedString::from(format!("text-{}", post.id));
        wait_until(cx, |cx| shows(window, &text, cx));
        let [mention_row, follow_row, text] = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                [
                    format!("notification-{}", mentioned.id),
                    format!("notification-{}", followed.id),
                    text.to_string(),
                ]
                .map(|id| window.find(SharedString::from(id)).bounds())
            })
            .expect("app window");
        for row in [mention_row, follow_row] {
            assert_eq!(row.size.width, width, "{row:?}");
        }
        assert!(text.right() <= width, "{text:?}");
        assert!(text.size.height > px(40.), "{text:?} is one line");
    }
}
