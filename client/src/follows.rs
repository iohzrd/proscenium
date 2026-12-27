//! The Follows page: whom the user follows (with following by Node ID, or by scanning a
//! profile's QR code where there is a camera), who follows them, follow requests, and the
//! muted and blocked users.

use crate::app::{close_scanner, open_profile, reload_feed, show_scanner};
use crate::bridge::Node;
use crate::cache::Cache;
use crate::haptics;
use crate::links::{ProfileLink, parse_scanned};
use crate::post::avatar;
use crate::scale::ScaledAvatar;
use crate::scanner::{self, ScanEvent, Scanner, Unavailable};
use crate::translate::{tr, tr_key, tr_n};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, FontWeight, IntoElement,
    ListAlignment, ListState, ParentElement, PromptLevel, Render, SharedString, Styled,
    Subscription, Task, TestSupportExt, Window, div, list, prelude::*, px,
};
use node::api::{self, FollowOutcome};
use node::error::CmdResult;
use protocol::{FollowRequestEntry, Pubkey, SocialGraphEntry, short_id};
use std::collections::HashSet;
use std::future::Future;
use std::ops::Range;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FollowsTab {
    Following,
    Followers,
    Requests,
}

const TABS: [FollowsTab; 3] = [
    FollowsTab::Following,
    FollowsTab::Followers,
    FollowsTab::Requests,
];

/// A collapsible list below the tabs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    Resolved,
    Muted,
    Blocked,
}

impl Section {
    fn key(self) -> &'static str {
        match self {
            Section::Resolved => "resolved",
            Section::Muted => "muted",
            Section::Blocked => "blocked",
        }
    }
}

/// A row of the list below the tabs. Indexes point into the view's lists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Row {
    /// The input for a Node ID to follow.
    Add,
    /// The text shown when the tab's list is empty.
    Empty,
    Following(usize),
    Follower(usize),
    /// A pending follow request.
    Request(usize),
    /// The toggle of a section and its number of users.
    Toggle(Section, usize),
    /// A user of an open section: a resolved request, or a muted or blocked user.
    Entry(Section, usize),
}

/// A message about the last action.
struct Notice {
    text: SharedString,
    error: bool,
}

pub struct FollowsView {
    cache: Entity<Cache>,
    tab: FollowsTab,
    follows: Vec<SocialGraphEntry>,
    followers: Vec<SocialGraphEntry>,
    requests: Vec<FollowRequestEntry>,
    muted: Vec<Pubkey>,
    blocked: Vec<Pubkey>,
    open_sections: HashSet<&'static str>,
    /// The rows of the list below the tabs, drawn only when shown (`rows`).
    rows: Vec<Row>,
    list: ListState,
    input: Entity<InputState>,
    adding: bool,
    /// The scanner is open.
    scan: Option<Subscription>,
    notice: Option<Notice>,
    /// The last read of a list failed, so an empty list is not known to be empty.
    load_failed: bool,
    /// The pubkey last copied, shown as "Copied!" for a moment.
    copied: Option<Pubkey>,
    _copied_reset: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// Tell the user why a scan gave nothing to follow.
fn scan_error(message: &str, window: &mut Window, cx: &mut App) {
    let close = tr!("Close");
    let answer = window.prompt(PromptLevel::Warning, message, None, &[close.as_ref()], cx);
    cx.spawn(async move |_| {
        let _ = answer.await;
    })
    .detach();
}

/// `key` in groups of eight characters.
fn grouped(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    chars
        .chunks(8)
        .map(|group| group.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The part of `old` that `new` replaces, and the number of rows of `new` in its place:
/// what is not in common at the start and at the end.
fn changed<T: PartialEq>(old: &[T], new: &[T]) -> (Range<usize>, usize) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start..old.len() - end, new.len() - start - end)
}

/// Each user once, in the order first listed: a device can list a user twice.
fn dedupe<T>(list: Vec<T>, key: impl Fn(&T) -> &Pubkey) -> Vec<T> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|item| seen.insert(key(item).clone()))
        .collect()
}

impl FollowsView {
    pub fn new(cache: Entity<Cache>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr!("Paste a Node ID to follow...")));
        let subscriptions = vec![
            cx.observe(&cache, |_, _, cx| cx.notify()),
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.follow_from_input(window, cx),
                    // Follow is enabled only with text in the input.
                    InputEvent::Change => cx.notify(),
                    _ => {}
                }
            }),
        ];
        let mut this = Self {
            cache,
            tab: FollowsTab::Following,
            follows: Vec::new(),
            followers: Vec::new(),
            requests: Vec::new(),
            muted: Vec::new(),
            blocked: Vec::new(),
            open_sections: HashSet::new(),
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(500.)),
            input,
            adding: false,
            scan: None,
            notice: None,
            load_failed: false,
            copied: None,
            _copied_reset: None,
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    pub fn set_tab(&mut self, tab: FollowsTab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.requests_seen(cx);
        cx.notify();
    }

    /// The requests are shown: their notifications are dismissed.
    fn requests_seen(&self, cx: &mut Context<Self>) {
        if self.tab == FollowsTab::Requests {
            crate::notifications::follow_requests_read(cx);
        }
    }

    /// Read every list again, each time the page opens.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.requests_seen(cx);
        self.load_follows(cx);
        self.load_followers(cx);
        self.load_requests(cx);
        self.load_muted(cx);
        self.load_blocked(cx);
    }

    /// Run `fetch` on the node and give its result to `apply`, or show `failure`.
    fn load<T: Send + 'static>(
        &mut self,
        fetch: impl Future<Output = CmdResult<T>> + 'static,
        failure: &'static str,
        apply: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(value) => {
                        this.load_failed = false;
                        apply(this, value, cx);
                    }
                    Err(e) => {
                        this.load_failed = true;
                        log::warn!("{failure}: {e}");
                        this.show(crate::translate::text(failure), true);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_follows(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move { api::get_follows(&state).await });
        self.load(
            fetch,
            tr_key!("Failed to load follows"),
            |this, list, _| this.follows = dedupe(list, |f| &f.pubkey),
            cx,
        );
    }

    pub fn load_followers(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move { api::get_followers(&state).await });
        self.load(
            fetch,
            tr_key!("Failed to load followers"),
            |this, list, _| this.followers = dedupe(list, |f| &f.pubkey),
            cx,
        );
    }

    pub fn load_requests(&mut self, cx: &mut Context<Self>) {
        let fetch =
            Node::global(cx).call(|state| async move { api::get_follow_requests(&state).await });
        self.load(
            fetch,
            tr_key!("Failed to load follow requests"),
            |this, list, _| this.requests = dedupe(list, |r| &r.pubkey),
            cx,
        );
    }

    fn load_muted(&mut self, cx: &mut Context<Self>) {
        let fetch =
            Node::global(cx).call(|state| async move { api::get_muted_pubkeys(&state).await });
        self.load(
            fetch,
            tr_key!("Failed to load muted users"),
            |this, list, _| this.muted = dedupe(list, |p| p),
            cx,
        );
    }

    fn load_blocked(&mut self, cx: &mut Context<Self>) {
        let fetch =
            Node::global(cx).call(|state| async move { api::get_blocked_pubkeys(&state).await });
        self.load(
            fetch,
            tr_key!("Failed to load blocked users"),
            |this, list, _| this.blocked = dedupe(list, |p| p),
            cx,
        );
    }

    fn show(&mut self, text: impl Into<SharedString>, error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            error,
        });
    }

    fn follow_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let node_id = self.input.read(cx).value().trim().to_lowercase();
        if node_id.is_empty() || self.adding {
            return;
        }
        let Ok(node_id) = node_id.parse() else {
            self.show(tr!("A Node ID is 64 hex digits"), true);
            cx.notify();
            return;
        };
        self.follow_node(node_id, None, true, window, cx);
    }

    /// Follow the user whose device has `node_id`. With `expected`, the node refuses
    /// unless the device reports that public key. `from_input`: the input is cleared
    /// once followed.
    fn follow_node(
        &mut self,
        node_id: Pubkey,
        expected: Option<Pubkey>,
        from_input: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.adding {
            return;
        }
        self.adding = true;
        self.notice = None;
        let follow = Node::global(cx)
            .call(move |state| async move { api::follow_user(&state, node_id, expected).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = follow.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.adding = false;
                let clear = match result {
                    Ok(FollowOutcome::Followed) => {
                        this.show(tr!("Followed"), false);
                        crate::app::reload_mention_users(cx);
                        true
                    }
                    Ok(FollowOutcome::Pending) => {
                        this.show(
                            tr!("Follow request sent. Their posts appear once they approve it."),
                            false,
                        );
                        true
                    }
                    Ok(FollowOutcome::Denied) => {
                        this.show(tr!("Follow request denied"), true);
                        false
                    }
                    Err(e) => {
                        this.show(tr!("Error: {error}", error = e), true);
                        false
                    }
                };
                if clear {
                    if from_input {
                        this.input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    this.load_follows(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Open the scanner for a profile's QR code.
    fn scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scan.is_some() {
            return;
        }
        let scanner = cx.new(|cx| Scanner::new(tr!("Point camera at a QR code"), cx));
        let events = cx.subscribe_in(
            &scanner,
            window,
            |this, _, event: &ScanEvent, window, cx| {
                this.scan = None;
                close_scanner(cx);
                match event {
                    ScanEvent::Scanned(text) => this.scanned(text, window, cx),
                    ScanEvent::Unavailable(Unavailable::Denied) => {
                        scan_error(&tr!("Camera permission denied"), window, cx)
                    }
                    ScanEvent::Unavailable(Unavailable::Error(e)) => {
                        scan_error(&tr!("Scan error: {error}", error = e), window, cx)
                    }
                    ScanEvent::Cancel => {}
                }
            },
        );
        self.scan = Some(events);
        show_scanner(scanner, cx);
    }

    /// Read the profile link scanned: without a device in the link, the first device of
    /// the user that the node knows; then ask whether to follow.
    fn scanned(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ProfileLink { pubkey, transport }) = parse_scanned(text) else {
            scan_error(&tr!("The scanned code is not an invite link."), window, cx);
            return;
        };
        haptics::success(cx);
        let user = pubkey.clone();
        let device = Node::global(cx).call(move |state| async move {
            Ok(match transport {
                Some(node_id) => Some(node_id),
                None => api::get_peer_node_ids(&state, user)
                    .await
                    .ok()
                    .and_then(|ids| ids.into_iter().next()),
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            let node_id = device.await.ok().flatten();
            let _ = this.update_in(cx, |this, window, cx| match node_id {
                Some(node_id) => this.confirm_scanned(pubkey, node_id, window, cx),
                _ => {
                    this.show(
                        tr!("The code does not contain a Node ID for this user"),
                        true,
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Follow the scanned user through `node_id` once the user confirms their key.
    fn confirm_scanned(
        &mut self,
        pubkey: Pubkey,
        node_id: Pubkey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hint = tr!(
            "Compare it with the key the user shows on their profile. The \
             follow is rejected if the scanned device reports another key."
        );
        let name = self
            .cache
            .read(cx)
            .profile(&pubkey)
            .map(|profile| profile.display_name.trim().to_string())
            .filter(|name| !name.is_empty());
        // In groups, which are easier to compare, and which a narrow prompt can wrap.
        let key = grouped(&pubkey.to_string());
        let detail = match name {
            Some(name) => format!("{name}\n{key}\n\n{hint}"),
            None => format!("{key}\n\n{hint}"),
        };
        let (follow, cancel) = (tr!("Follow"), tr!("Cancel"));
        let answer = window.prompt(
            PromptLevel::Info,
            &tr!("Follow the user with this public key?"),
            Some(&detail),
            &[follow.as_ref(), cancel.as_ref()],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.follow_node(node_id, Some(pubkey), false, window, cx)
            });
        })
        .detach();
    }

    /// Unfollow `pubkey` once the user confirms; their posts leave storage and the feed.
    fn unfollow(&mut self, pubkey: Pubkey, window: &mut Window, cx: &mut Context<Self>) {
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
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let result = node
                .call(move |state| async move { api::unfollow_user(&state, pubkey).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.load_follows(cx);
                        reload_feed(cx);
                    }
                    Err(e) => this.show(tr!("Error: {error}", error = e), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Approve or deny the request of `pubkey`.
    fn decide(&mut self, pubkey: Pubkey, approve: bool, cx: &mut Context<Self>) {
        self.notice = None;
        let decide = Node::global(cx).call(move |state| async move {
            if approve {
                api::approve_follow_request(&state, pubkey).await
            } else {
                api::deny_follow_request(&state, pubkey).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = decide.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(true) => this.show(
                        if approve {
                            tr!("Approved")
                        } else {
                            tr!("Denied")
                        },
                        false,
                    ),
                    Ok(false) => this.show(tr!("The request is no longer pending"), true),
                    Err(e) => this.show(tr!("Error: {error}", error = e), true),
                }
                this.load_requests(cx);
                if approve {
                    this.load_followers(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Unmute or unblock `pubkey`; their posts return to the feed.
    fn lift(&mut self, pubkey: Pubkey, section: Section, cx: &mut Context<Self>) {
        self.notice = None;
        let unblocked = pubkey.clone();
        let lift = Node::global(cx).call(move |state| async move {
            match section {
                Section::Blocked => api::unblock_user(&state, pubkey).await,
                _ => api::unmute_user(&state, pubkey).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = lift.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        match section {
                            Section::Blocked => {
                                this.load_blocked(cx);
                                // The avatar of an unblocked user is shown again.
                                this.cache
                                    .update(cx, |cache, cx| cache.reload_profile(unblocked, cx));
                            }
                            _ => this.load_muted(cx),
                        }
                        reload_feed(cx);
                    }
                    Err(e) => this.show(tr!("Error: {error}", error = e), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Delete what this device stores of the blocked user `pubkey`, once the user
    /// confirms.
    fn delete_content(&mut self, pubkey: Pubkey, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        let (delete, cancel) = (tr!("Delete"), tr!("Cancel"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr!("Delete this user's posts and messages?"),
            Some(
                tr!(
                    "Their posts, the media of those posts, their likes and their profile \
                     picture are deleted from this device, and your conversation with them \
                     from all your devices."
                )
                .as_ref(),
            ),
            &[delete.as_ref(), cancel.as_ref()],
            cx,
        );
        let node = Node::global(cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let result =
                node.call(move |state| async move {
                    api::delete_blocked_user_content(&state, pubkey).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(posts) => this.show(
                        tr_n!("Deleted {n} post", "Deleted {n} posts", n = posts),
                        false,
                    ),
                    Err(e) => this.show(tr!("Error: {error}", error = e), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy(&mut self, pubkey: Pubkey, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(pubkey.to_string()));
        self.copied = Some(pubkey);
        self._copied_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn pending(&self) -> impl Iterator<Item = &FollowRequestEntry> {
        self.requests.iter().filter(|r| r.status == "pending")
    }

    /// A user in a list of `list`: their avatar, name and short id, which open their
    /// profile, then `actions`.
    fn person(
        &self,
        list: &str,
        pubkey: &Pubkey,
        online: Option<bool>,
        actions: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let name = cache.display_name(pubkey);
        let short = short_id(pubkey).to_string();
        let target = pubkey.clone();
        h_flex()
            .id(SharedString::from(format!("{list}-{pubkey}")))
            .test_support()
            .gap_3()
            .px_4()
            .py_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .id(SharedString::from(format!("{list}-open-{pubkey}")))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| open_profile(target.clone(), cx))
                    .child(avatar(cache, pubkey).scaled(Size::Medium).flex_shrink_0())
                    .child(
                        v_flex()
                            .min_w_0()
                            .when(*name != short, |this| {
                                this.child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(name.clone()),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .font_family(theme.mono_font_family.clone())
                                    .child(short),
                            )
                            .when_some(online, |this, online| {
                                this.child(
                                    div()
                                        .id(SharedString::from(format!("{list}-status-{pubkey}")))
                                        .test_support()
                                        .text_xs()
                                        .text_color(if online {
                                            theme.success
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .child(if online {
                                            tr!("online")
                                        } else {
                                            tr!("offline")
                                        }),
                                )
                            }),
                    ),
            )
            .child(h_flex().flex_none().gap_2().children(actions))
            .into_any_element()
    }

    fn copy_button(&self, list: &str, pubkey: &Pubkey, cx: &mut Context<Self>) -> AnyElement {
        let copied = self.copied.as_ref() == Some(pubkey);
        let target = pubkey.clone();
        Button::new(SharedString::from(format!("{list}-copy-{pubkey}")))
            .label(if copied {
                tr!("Copied!")
            } else {
                tr!("Copy key")
            })
            .small()
            .outline()
            .on_click(cx.listener(move |this, _, _, cx| this.copy(target.clone(), cx)))
            .into_any_element()
    }

    fn empty(text: SharedString, cx: &Context<Self>) -> AnyElement {
        div()
            .p_4()
            .text_color(cx.theme().muted_foreground)
            .child(text)
            .into_any_element()
    }

    /// The rows of the list below the tabs, in order: the shown tab's, then the muted and
    /// the blocked users.
    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        match self.tab {
            FollowsTab::Following => {
                rows.push(Row::Add);
                rows.extend((0..self.follows.len()).map(Row::Following));
                if self.follows.is_empty() {
                    rows.push(Row::Empty);
                }
            }
            FollowsTab::Followers => {
                rows.extend((0..self.followers.len()).map(Row::Follower));
                if self.followers.is_empty() {
                    rows.push(Row::Empty);
                }
            }
            FollowsTab::Requests => {
                let (pending, resolved): (Vec<usize>, Vec<usize>) =
                    (0..self.requests.len()).partition(|ix| self.requests[*ix].status == "pending");
                if pending.is_empty() {
                    rows.push(Row::Empty);
                }
                rows.extend(pending.into_iter().map(Row::Request));
                self.section_rows(Section::Resolved, resolved, &mut rows);
            }
        }
        self.section_rows(Section::Muted, (0..self.muted.len()).collect(), &mut rows);
        self.section_rows(
            Section::Blocked,
            (0..self.blocked.len()).collect(),
            &mut rows,
        );
        rows
    }

    /// The rows of the collapsible `section` with the entries `entries`, if it has any:
    /// its toggle, and the entries while it is open.
    fn section_rows(&self, section: Section, entries: Vec<usize>, rows: &mut Vec<Row>) {
        if entries.is_empty() {
            return;
        }
        rows.push(Row::Toggle(section, entries.len()));
        if self.open_sections.contains(section.key()) {
            rows.extend(entries.into_iter().map(|ix| Row::Entry(section, ix)));
        }
    }

    /// Show the rows `rows` in the list, keeping its scroll position on the rows that
    /// stay.
    fn set_rows(&mut self, rows: Vec<Row>) {
        if rows == self.rows {
            return;
        }
        let (old, new) = changed(&self.rows, &rows);
        self.list.splice(old, new);
        self.rows = rows;
    }

    /// The row at `ix` of the list; the profile of its user loads.
    fn row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(ix).copied() else {
            return div().into_any_element();
        };
        let user = match row {
            Row::Following(ix) => self.follows.get(ix).map(|f| &f.pubkey),
            Row::Follower(ix) => self.followers.get(ix).map(|f| &f.pubkey),
            Row::Request(ix) | Row::Entry(Section::Resolved, ix) => {
                self.requests.get(ix).map(|r| &r.pubkey)
            }
            Row::Entry(Section::Muted, ix) => self.muted.get(ix),
            Row::Entry(Section::Blocked, ix) => self.blocked.get(ix),
            Row::Add | Row::Empty | Row::Toggle(..) => None,
        };
        if let Some(pubkey) = user {
            let pubkey = pubkey.clone();
            self.cache
                .update(cx, |cache, cx| cache.want_profiles([pubkey], cx));
        }
        match row {
            Row::Add => self.add_row(cx),
            Row::Empty if self.load_failed => Self::empty(
                tr!("The list could not be read. Open the page again to retry."),
                cx,
            ),
            Row::Empty => Self::empty(
                match self.tab {
                    FollowsTab::Following => {
                        tr!("Not following anyone yet. Paste a Node ID above to follow someone!")
                    }
                    FollowsTab::Followers => {
                        tr!("No followers yet. Share your Node ID for others to follow you!")
                    }
                    FollowsTab::Requests => tr!("No pending follow requests."),
                },
                cx,
            ),
            Row::Following(ix) => self.following_row(ix, cx),
            Row::Follower(ix) => self.follower_row(ix, cx),
            Row::Request(ix) => self.request_row(ix, cx),
            Row::Toggle(section, count) => self.toggle(section, count, cx),
            Row::Entry(Section::Resolved, ix) => self.resolved_row(ix, cx),
            Row::Entry(section, ix) => self.moderated_row(section, ix, cx),
        }
    }

    /// The input for a Node ID to follow, with Scan and Follow.
    fn add_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let empty = self.input.read(cx).value().trim().is_empty();
        h_flex()
            .gap_2()
            .px_4()
            .py_2()
            .child(
                div()
                    .id("follow-input")
                    .test_support()
                    .flex_1()
                    .child(Input::new(&self.input)),
            )
            .when(scanner::available(cx), |row| {
                row.child(
                    Button::new("scan-node")
                        .label(tr!("Scan"))
                        .small()
                        .outline()
                        .on_click(cx.listener(|this, _, window, cx| this.scan(window, cx))),
                )
            })
            .child(
                Button::new("follow-node")
                    .label(if self.adding {
                        tr!("Following...")
                    } else {
                        tr!("Follow")
                    })
                    .small()
                    .primary()
                    .disabled(empty || self.adding)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.follow_from_input(window, cx)),
                    ),
            )
            .into_any_element()
    }

    fn following_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(follow) = self.follows.get(ix) else {
            return div().into_any_element();
        };
        let pubkey = follow.pubkey.clone();
        let unfollow = Button::new(SharedString::from(format!("unfollow-{pubkey}")))
            .label(tr!("Unfollow"))
            .small()
            .danger()
            .on_click(
                cx.listener(move |this, _, window, cx| this.unfollow(pubkey.clone(), window, cx)),
            )
            .into_any_element();
        let actions = vec![self.copy_button("following", &follow.pubkey, cx), unfollow];
        self.person("following", &follow.pubkey, None, actions, cx)
    }

    fn follower_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(follower) = self.followers.get(ix) else {
            return div().into_any_element();
        };
        let actions = vec![self.copy_button("followers", &follower.pubkey, cx)];
        self.person(
            "followers",
            &follower.pubkey,
            Some(follower.is_online),
            actions,
            cx,
        )
    }

    fn request_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(request) = self.requests.get(ix) else {
            return div().into_any_element();
        };
        let decision = |approve: bool, cx: &mut Context<Self>| {
            let pubkey = request.pubkey.clone();
            let button = Button::new(SharedString::from(format!(
                "{}-{}",
                if approve { "approve" } else { "deny" },
                request.pubkey
            )))
            .label(if approve { tr!("Approve") } else { tr!("Deny") })
            .small()
            .on_click(cx.listener(move |this, _, _, cx| this.decide(pubkey.clone(), approve, cx)));
            if approve {
                button.primary()
            } else {
                button.danger()
            }
            .into_any_element()
        };
        let actions = vec![decision(true, cx), decision(false, cx)];
        self.person("requests", &request.pubkey, None, actions, cx)
    }

    fn resolved_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(request) = self.requests.get(ix) else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let status = div()
            .id(SharedString::from(format!("status-{}", request.pubkey)))
            .test_support()
            .text_sm()
            .text_color(match request.status.as_str() {
                "approved" => theme.success,
                "denied" => theme.danger,
                _ => theme.muted_foreground,
            })
            .child(match request.status.as_str() {
                "approved" => tr!("approved"),
                "denied" => tr!("denied"),
                other => SharedString::from(other.to_string()),
            })
            .into_any_element();
        self.person("resolved", &request.pubkey, None, vec![status], cx)
    }

    /// The toggle of the collapsible `section` of `count` users.
    fn toggle(&self, section: Section, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let key = section.key();
        let title = match section {
            Section::Resolved => tr!("Resolved ({count})", count = count),
            Section::Muted => tr!("Muted ({count})", count = count),
            Section::Blocked => tr!("Blocked ({count})", count = count),
        };
        div()
            .id(SharedString::from(format!("toggle-{key}")))
            .test_support()
            .px_4()
            .py_2()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover(|style| style.text_color(theme.foreground))
            .child(title)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.open_sections.remove(key) {
                    this.open_sections.insert(key);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// A muted or blocked user, with a button that lifts it; a blocked user also has one
    /// that deletes what this device stores of them.
    fn moderated_row(&self, section: Section, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let (pubkeys, action, label) = match section {
            Section::Blocked => (&self.blocked, "unblock", tr!("Unblock")),
            _ => (&self.muted, "unmute", tr!("Unmute")),
        };
        let Some(pubkey) = pubkeys.get(ix) else {
            return div().into_any_element();
        };
        let target = pubkey.clone();
        let button = Button::new(SharedString::from(format!("{action}-{pubkey}")))
            .label(label)
            .small()
            .outline()
            .on_click(cx.listener(move |this, _, _, cx| this.lift(target.clone(), section, cx)))
            .into_any_element();
        let mut actions = Vec::new();
        if section == Section::Blocked {
            let target = pubkey.clone();
            actions.push(
                Button::new(SharedString::from(format!("delete-posts-{pubkey}")))
                    .label(tr!("Delete posts"))
                    .small()
                    .outline()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.delete_content(target.clone(), window, cx)
                    }))
                    .into_any_element(),
            );
        }
        actions.push(button);
        self.person(section.key(), pubkey, None, actions, cx)
    }

    #[cfg(test)]
    pub fn tab(&self) -> FollowsTab {
        self.tab
    }

    #[cfg(test)]
    pub fn follows(&self) -> &[SocialGraphEntry] {
        &self.follows
    }
}

impl Render for FollowsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pending = self.pending().count();
        let selected = TABS.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        let tabs = TabBar::new("follows-tabs")
            .underline()
            .selected_index(selected)
            .child(Tab::new().label(tr!("Following ({count})", count = self.follows.len())))
            .child(Tab::new().label(tr!("Followers ({count})", count = self.followers.len())))
            .child(Tab::new().label(if pending > 0 {
                tr!("Requests ({count})", count = pending)
            } else {
                tr!("Requests")
            }))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.set_tab(TABS[*ix], cx);
            }));
        let rows = self.rows();
        self.set_rows(rows);
        let theme = cx.theme();
        let notice = self.notice.as_ref().map(|notice| {
            div()
                .id("follows-notice")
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
        v_flex().size_full().child(tabs).children(notice).child(
            div()
                .id("follows-list")
                .test_support()
                .flex_1()
                .min_h_0()
                .child(
                    list(
                        self.list.clone(),
                        cx.processor(|this, ix, _, cx| {
                            // The list lays out a row at the width of its content unless
                            // the row sets one.
                            div().w_full().child(this.row(ix, cx)).into_any_element()
                        }),
                    )
                    .size_full(),
                )
                .vertical_scrollbar(&self.list),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, shows};
    use crate::scanner::FeedSender;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, TestAppContext};
    use protocol::test_util::*;

    #[test]
    fn changed_rows_are_what_is_not_in_common_at_both_ends() {
        assert_eq!(changed(&[1, 2, 3], &[1, 2, 3]), (3..3, 0));
        assert_eq!(changed(&[1, 2, 3], &[1, 9, 3]), (1..2, 1));
        assert_eq!(changed(&[1, 2, 3], &[1, 3]), (1..2, 0));
        assert_eq!(changed(&[1, 3], &[1, 2, 3]), (1..1, 1));
        assert_eq!(changed(&[], &[1, 2]), (0..0, 2));
        assert_eq!(changed(&[1, 2], &[]), (0..2, 0));
        // A repeated row is counted once, at the start.
        assert_eq!(changed(&[1, 1], &[1]), (1..2, 0));
        assert_eq!(changed(&[7, 1, 2], &[8, 1, 2]), (0..1, 1));
    }

    fn act(
        window: AnyWindowHandle,
        cx: &mut TestAppContext,
        action: impl FnOnce(&mut Window, &mut gpui_kit::App),
    ) {
        cx.update_window(window, |_, window, cx| action(window, cx))
            .expect("app window");
        cx.run_until_parked();
    }

    /// The text of the notice, once there is one.
    fn notice(view: &Entity<FollowsView>, cx: &mut TestAppContext) -> String {
        let mut text = None;
        wait_until(cx, |cx| {
            text = view.read_with(cx, |view, _| {
                view.notice.as_ref().map(|n| n.text.to_string())
            });
            text.is_some()
        });
        text.expect("found above")
    }

    #[gpui_kit::test]
    fn users_are_followed_by_node_id_and_unfollowed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        let muted = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.introduce(&peer);
        let (bea, other) = (peer.pubkey(), muted.pubkey());
        let other_ = other.clone();
        node.run(move |state| async move { api::mute_user(&state, other_).await });
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.follows().clone());
        click(window, "nav-follows", cx);
        cx.run_until_parked();
        assert!(!shows(window, &format!("following-{bea}"), cx));
        let width = |id: &str, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id.to_string()).bounds().size.width
            })
            .expect("app window")
        };
        // The field takes the room beside its buttons.
        let list = width("follows-list", cx);
        assert!(width("follow-input", cx) > list / 2., "of {list:?}");

        click(window, "follow-node", cx);
        cx.run_until_parked();
        // With no text, Follow does nothing.
        assert!(view.read_with(cx, |view, _| view.notice.is_none()));

        let input = view.read_with(cx, |view, _| view.input.clone());
        let set = |text: &str, cx: &mut TestAppContext| {
            let text = text.to_string();
            act(window, cx, |window, cx| {
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            });
        };
        set("not a node id", cx);
        click(window, "follow-node", cx);
        assert_eq!(notice(&view, cx), "A Node ID is 64 hex digits");

        set(
            &format!("  {}  ", peer.node_id().to_string().to_uppercase()),
            cx,
        );
        click(window, "follow-node", cx);
        wait_until(cx, |cx| shows(window, &format!("following-{bea}"), cx));
        assert_eq!(notice(&view, cx), "Followed");
        assert_eq!(width(&format!("following-{bea}"), cx), list);
        assert!(input.read_with(cx, |input, _| input.value().is_empty()));

        click(window, &format!("following-copy-{bea}"), cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(bea.to_string()));

        // The muted user is listed under every tab until unmuted.
        assert!(!shows(window, &format!("muted-{other}"), cx));
        click(window, "toggle-muted", cx);
        cx.run_until_parked();
        assert!(shows(window, &format!("muted-{other}"), cx));
        click(window, &format!("unmute-{other}"), cx);
        wait_until(cx, |cx| !shows(window, "toggle-muted", cx));

        click(window, &format!("unfollow-{bea}"), cx);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(shows(window, &format!("following-{bea}"), cx));
        click(window, &format!("unfollow-{bea}"), cx);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Unfollow");
        wait_until(cx, |cx| !shows(window, &format!("following-{bea}"), cx));
        assert!(view.read_with(cx, |view, _| view.follows().is_empty()));
    }

    #[gpui_kit::test]
    fn a_blocked_users_posts_are_deleted_from_the_blocked_list(cx: &mut TestAppContext) {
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
        let (synced, blocked) = (bea.clone(), bea.clone());
        node.run(move |state| async move { api::sync_posts(&state, synced).await });
        node.run(move |state| async move { api::block_user(&state, blocked).await });
        let stored = |node: &TestNode| {
            let id = post.id.clone();
            node.run(move |state| async move { api::get_post(&state, id).await })
                .is_some()
        };
        assert!(stored(&node));

        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.follows().clone());
        click(window, "nav-follows", cx);
        wait_until(cx, |cx| shows(window, "toggle-blocked", cx));
        click(window, "toggle-blocked", cx);
        cx.run_until_parked();

        // Cancel deletes nothing.
        click(window, &format!("delete-posts-{bea}"), cx);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(stored(&node));
        click(window, &format!("delete-posts-{bea}"), cx);
        cx.simulate_prompt_answer("Delete");
        assert_eq!(notice(&view, cx), "Deleted 1 post");
        assert!(!stored(&node));
        // The user stays blocked until Unblock.
        assert!(shows(window, &format!("blocked-{bea}"), cx));
        click(window, &format!("unblock-{bea}"), cx);
        wait_until(cx, |cx| !shows(window, "toggle-blocked", cx));
    }

    #[gpui_kit::test]
    fn a_scanned_profile_code_is_followed_once_confirmed(cx: &mut TestAppContext) {
        use crate::scanner::Feed;
        use crate::scanner::tests::{code_frame, frame, test_camera};
        use std::sync::Arc;
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.introduce(&peer);
        let (camera, camera_sender) = test_camera(None);
        cx.update(|cx| cx.set_global(camera));
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.follows().clone());
        click(window, "nav-follows", cx);
        cx.run_until_parked();

        let scan = |cx: &mut TestAppContext| {
            click(window, "scan-node", cx);
            wait_until(cx, |cx| shows(window, "scanner", cx));
            camera_sender.borrow().clone().expect("the camera started")
        };
        let show = |sender: &FeedSender, text: &str| {
            sender.send_replace(Some(Feed::Frame(Arc::new(code_frame(text, 4, (500, 150))))));
        };
        let prompt = |cx: &mut TestAppContext| {
            wait_until(cx, |cx| cx.has_pending_prompt());
            cx.pending_prompt().expect("a prompt")
        };

        // A frame without a code is shown; a code that is no profile link is reported,
        // and the scanner closes with its camera.
        let sender = scan(cx);
        sender.send_replace(Some(Feed::Frame(Arc::new(frame(
            64,
            48,
            0,
            |_, _| 90,
            (128, 128),
        )))));
        wait_until(cx, |cx| shows(window, "scanner-picture", cx));
        show(&sender, "https://example.com");
        let (message, _) = prompt(cx);
        assert_eq!(message, "The scanned code is not an invite link.");
        assert!(!shows(window, "scanner", cx));
        assert!(sender.is_closed());
        cx.simulate_prompt_answer("Close");

        // Cancel closes the scanner.
        let sender = scan(cx);
        click(window, "scanner-cancel", cx);
        wait_until(cx, |cx| !shows(window, "scanner", cx));
        assert!(sender.is_closed());
        assert!(!cx.has_pending_prompt());

        // Bea's code is followed through the device it names once her key is confirmed.
        let bea = peer.pubkey();
        let link = crate::qr::profile_link(&bea, Some(&peer.node_id()));
        show(&scan(cx), &link);
        let (message, detail) = prompt(cx);
        assert_eq!(message, "Follow the user with this public key?");
        assert!(detail.contains(&grouped(&bea.to_string())), "{detail}");
        assert_eq!(grouped("0123456789abcdefg"), "01234567 89abcdef g");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.follows().is_empty()));
        show(&scan(cx), &link);
        prompt(cx);
        cx.simulate_prompt_answer("Follow");
        wait_until(cx, |cx| shows(window, &format!("following-{bea}"), cx));
        assert_eq!(notice(&view, cx), "Followed");

        // A code without a device, for a user the node knows no device of.
        let stranger = pk("stranger");
        show(&scan(cx), &crate::qr::profile_link(&stranger, None));
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| {
                view.notice.as_ref().map(|n| n.text.to_string())
            }) == Some("The code does not contain a Node ID for this user".into())
        });
        assert!(!cx.has_pending_prompt());

        // A camera that fails.
        let sender = scan(cx);
        sender.send_replace(Some(Feed::Error("The camera was disconnected".into())));
        let (message, _) = prompt(cx);
        assert_eq!(message, "Scan error: The camera was disconnected");
        assert!(sender.is_closed());
        cx.simulate_prompt_answer("Close");

        // Without the camera permission.
        cx.update(|cx| cx.set_global(test_camera(Some(Unavailable::Denied)).0));
        click(window, "scan-node", cx);
        let (message, _) = prompt(cx);
        assert_eq!(message, "Camera permission denied");
        assert!(!shows(window, "scanner", cx));
    }

    /// Two Private users who follow each other; one blocks the other and unblocks them.
    #[test]
    fn private_users_follow_each_other_again_after_an_unblock() {
        let (laptop, phone) = (TestNode::start_peer(), TestNode::start_peer());
        for (node, name) in [(&laptop, "Laptop"), (&phone, "Phone")] {
            node.run(move |state| async move {
                api::save_my_profile(
                    &state,
                    name.into(),
                    String::new(),
                    None,
                    None,
                    "private".into(),
                )
                .await
            });
        }
        laptop.introduce(&phone);
        let follow = |from: &TestNode, to: &TestNode| {
            let (node_id, pubkey) = (to.node_id(), to.pubkey());
            let following = from.begin(move |state| async move {
                api::follow_user(&state, node_id, Some(pubkey)).await
            });
            from.finish(following)
        };
        let follows = |from: &TestNode, to: &TestNode| {
            let pubkey = to.pubkey();
            from.run(|state| async move { api::get_follows(&state).await })
                .iter()
                .any(|f| f.pubkey == pubkey)
        };
        assert!(matches!(
            follow(&phone, &laptop),
            Ok(FollowOutcome::Pending)
        ));
        assert!(matches!(
            follow(&laptop, &phone),
            Ok(FollowOutcome::Followed)
        ));

        // The block removes the phone's follow and denies the laptop as a follower.
        let blocked = laptop.pubkey();
        phone.run(move |state| async move { api::block_user(&state, blocked).await });
        assert!(!follows(&phone, &laptop));

        // The unblock ends that denial: both follow again, and a follow that the laptop
        // makes anew is approved too.
        let unblocked = laptop.pubkey();
        phone.run(move |state| async move { api::unblock_user(&state, unblocked).await });
        assert!(matches!(
            follow(&phone, &laptop),
            Ok(FollowOutcome::Followed)
        ));
        assert!(matches!(
            follow(&laptop, &phone),
            Ok(FollowOutcome::Followed)
        ));
        let unfollowed = phone.pubkey();
        laptop.run(move |state| async move { api::unfollow_user(&state, unfollowed).await });
        assert!(matches!(
            follow(&laptop, &phone),
            Ok(FollowOutcome::Followed)
        ));
        let requests = phone.run(|state| async move { api::get_follow_requests(&state).await });
        let request = requests
            .iter()
            .find(|r| r.pubkey == laptop.pubkey())
            .expect("the laptop's request");
        assert_eq!(request.status, "approved");
    }

    /// A followed user's device that does not serve the sync is asked to follow again,
    /// and the answer says why their posts do not arrive.
    #[test]
    fn a_refused_sync_asks_to_follow_again() {
        use node::api::FollowAccess;
        use node::error::AppError;
        let profile = |node: &TestNode, name: &'static str, visibility: &'static str| {
            node.run(move |state| async move {
                api::save_my_profile(
                    &state,
                    name.into(),
                    String::new(),
                    None,
                    None,
                    visibility.into(),
                )
                .await
            });
        };
        let (laptop, phone, listed) = (
            TestNode::start_peer(),
            TestNode::start_peer(),
            TestNode::start_peer(),
        );
        profile(&laptop, "Laptop", "private");
        profile(&phone, "Phone", "private");
        profile(&listed, "Listed", "listed");
        laptop.introduce(&phone);
        phone.introduce(&listed);
        let follow = |from: &TestNode, to: &TestNode| {
            let (node_id, pubkey) = (to.node_id(), to.pubkey());
            let following = from.begin(move |state| async move {
                api::follow_user(&state, node_id, Some(pubkey)).await
            });
            from.finish(following)
        };
        let sync = |from: &TestNode, of: &TestNode| {
            let pubkey = of.pubkey();
            let syncing =
                from.begin(move |state| async move { api::sync_posts(&state, pubkey).await });
            from.finish(syncing)
        };
        let access = |from: &TestNode, of: &TestNode| {
            let pubkey = of.pubkey();
            from.run(move |state| async move { api::get_follow_access(&state, pubkey).await })
        };
        let post = |node: &TestNode, text: &'static str| {
            node.run(move |state| async move {
                api::create_post(&state, api::NewPost::text(text)).await
            });
        };
        assert!(matches!(
            follow(&phone, &laptop),
            Ok(FollowOutcome::Pending)
        ));
        assert_eq!(access(&phone, &laptop), Some(FollowAccess::Pending));
        assert!(matches!(
            follow(&laptop, &phone),
            Ok(FollowOutcome::Followed)
        ));
        assert!(sync(&phone, &laptop).is_ok());
        assert_eq!(access(&phone, &laptop), None);

        // The phone blocks and unblocks the laptop, and follows it again: the laptop is
        // no longer approved. Its next sync is refused, so it asks to follow again, is
        // approved, and receives the post in that same sync.
        let (blocked, unblocked) = (laptop.pubkey(), laptop.pubkey());
        phone.run(move |state| async move { api::block_user(&state, blocked).await });
        phone.run(move |state| async move { api::unblock_user(&state, unblocked).await });
        assert!(matches!(
            follow(&phone, &laptop),
            Ok(FollowOutcome::Followed)
        ));
        post(&phone, "after the unblock");
        let synced = sync(&laptop, &phone).expect("served after asking again");
        assert_eq!(synced.posts.len(), 1);
        assert_eq!(access(&laptop, &phone), None);

        // The laptop unfollows the phone. Its Private profile then serves no one who it
        // does not follow: the phone's request is still approved, and its sync refused.
        let unfollowed = phone.pubkey();
        laptop.run(move |state| async move { api::unfollow_user(&state, unfollowed).await });
        assert!(matches!(
            sync(&phone, &laptop),
            Err(AppError::NotAuthorized)
        ));
        assert_eq!(access(&phone, &laptop), Some(FollowAccess::NotFollowedBack));
        // Once the laptop follows back, the next sync is served.
        assert!(matches!(
            follow(&laptop, &phone),
            Ok(FollowOutcome::Followed)
        ));
        assert!(sync(&phone, &laptop).is_ok());
        assert_eq!(access(&phone, &laptop), None);

        // A Listed user who denies the request. The request the phone sent counts as
        // the node's own, so a refused sync soon after it does not ask again.
        assert!(matches!(
            follow(&phone, &listed),
            Ok(FollowOutcome::Pending)
        ));
        assert_eq!(access(&phone, &listed), Some(FollowAccess::Pending));
        let denied = phone.pubkey();
        assert!(
            listed.run(move |state| async move { api::deny_follow_request(&state, denied).await })
        );
        assert!(matches!(
            sync(&phone, &listed),
            Err(AppError::NotAuthorized)
        ));
        assert_eq!(access(&phone, &listed), Some(FollowAccess::Pending));
        // Later, a refused sync asks again and learns of the denial.
        let asked = listed.pubkey();
        phone.run(move |state| async move {
            api::let_follow_request_be_sent_again(&state, &asked);
            Ok(())
        });
        assert!(matches!(
            sync(&phone, &listed),
            Err(AppError::NotAuthorized)
        ));
        assert_eq!(access(&phone, &listed), Some(FollowAccess::Denied));

        // Unfollowing forgets the state; a user who is not followed is not asked.
        let unfollowed = listed.pubkey();
        phone.run(move |state| async move { api::unfollow_user(&state, unfollowed).await });
        assert_eq!(access(&phone, &listed), None);
        assert!(matches!(
            sync(&phone, &listed),
            Err(AppError::NotAuthorized)
        ));
        assert_eq!(access(&phone, &listed), None);
    }

    #[gpui_kit::test]
    fn follow_requests_are_approved_or_denied(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.run(|state| async move {
            api::save_my_profile(
                &state,
                "Tess".into(),
                String::new(),
                None,
                None,
                "listed".into(),
            )
            .await
        });
        let (bea, cy) = (TestNode::start_peer(), TestNode::start_peer());
        bea.set_profile("Bea");
        cy.set_profile("Cy");
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.follows().clone());
        let pending =
            |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.pending().count());
        for peer in [&bea, &cy] {
            node.introduce(peer);
            let (node_id, pubkey) = (node.node_id(), node.pubkey());
            let outcome = peer.run(move |state| async move {
                api::follow_user(&state, node_id, Some(pubkey)).await
            });
            assert!(matches!(outcome, FollowOutcome::Pending));
        }
        // The requests arrive as events while another page is shown.
        wait_until(cx, |cx| pending(cx) == 2);

        let activity = app.read_with(cx, |app, _| app.activity().clone());
        wait_until(cx, |cx| {
            activity.read_with(cx, |a, _| {
                a.notifications()
                    .iter()
                    .filter(|n| n.kind == "follow_request")
                    .count()
                    == 2
            })
        });
        click(window, "nav-activity", cx);
        let request = activity.read_with(cx, |a, _| a.notifications()[0].id.clone());
        wait_until(cx, |cx| {
            shows(window, &format!("review-request-{request}"), cx)
        });
        click(window, &format!("review-request-{request}"), cx);
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.tab()),
            FollowsTab::Requests
        );
        let (b, c) = (bea.pubkey(), cy.pubkey());
        assert!(shows(window, &format!("requests-{b}"), cx));

        click(window, &format!("approve-{b}"), cx);
        assert_eq!(notice(&view, cx), "Approved");
        click(window, &format!("deny-{c}"), cx);
        wait_until(cx, |cx| pending(cx) == 0);
        assert_eq!(notice(&view, cx), "Denied");
        click(window, "toggle-resolved", cx);
        cx.run_until_parked();
        assert!(shows(window, &format!("status-{b}"), cx));
        assert!(shows(window, &format!("status-{c}"), cx));

        // The approved user follows, so they are listed among the followers.
        act(window, cx, |window, cx| {
            window.within("follows-tabs").click(1usize, cx)
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.tab()),
            FollowsTab::Followers
        );
        wait_until(cx, |cx| shows(window, &format!("followers-{b}"), cx));
        assert!(shows(window, &format!("followers-status-{b}"), cx));
        assert!(!shows(window, &format!("followers-{c}"), cx));
    }
}
