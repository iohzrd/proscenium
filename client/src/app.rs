use crate::accent;
use crate::activity::ActivityView;
use crate::bridge::{Node, UiMessage};
use crate::cache::Cache;
use crate::call::{self, CallView};
use crate::devices::DevicesView;
use crate::discover::DiscoverView;
use crate::feed::FeedView;
use crate::follows::{FollowsTab, FollowsView};
use crate::legal::{self, Accepted, TermsAcceptance};
use crate::lightbox::{Lightbox, LightboxEvent};
use crate::messages::MessagesView;
use crate::notifications;
use crate::post::avatar;
use crate::post_list::PostListOwner;
use crate::preferences::PreferencesView;
use crate::profile::ProfileView;
use crate::scale::{ScaledAvatar, count_at_end, count_badge};
use crate::scanner::Scanner;
use crate::search::SearchView;
use crate::servers::ServersView;
use crate::stage::{self, LiveStage, StageIndicator, StageModel, StageView};
use crate::thread::ThreadView;
use crate::translate::tr;
use crate::welcome::{Finished, WelcomeView};
use gpui_kit::assets;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Size, TitleBar, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, Context, Decorations, Div, Entity, EntityId,
    FocusHandle, FontWeight, Global, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    PromptLevel, Rems, Render, SharedString, StatefulInteractiveElement, Styled, Subscription,
    Task, TestSupportExt, WeakEntity, Window, div, prelude::FluentBuilder, rems,
};
use node::api;
use node::host::AppEvent;
use node::types::{CallEvent, CallState, NodeStatus};
use protocol::{Id, MediaAttachment, Post, Pubkey, short_id};
use std::collections::{BTreeSet, HashSet};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// Below this window width the navigation is a bar below the page instead of a sidebar.
const NARROW_WIDTH: Rems = rems(37.5);

/// From this window width the live stages are also shown in a panel beside the page.
const WIDE_WIDTH: Rems = rems(71.875);

/// The height of the bottom navigation bar.
const TAB_BAR_HEIGHT: Rems = rems(3.5);

/// Most pages kept for going back.
const MAX_HISTORY: usize = 20;
/// Delay of a reload of the shown posts' engagement after an event that names no post: a
/// sync sends many such events in a row.
const ENGAGEMENT_RELOAD_DELAY: Duration = Duration::from_millis(500);

/// How often the node's status is read again.
const STATUS_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone)]
enum Page {
    Feed,
    Activity,
    Messages,
    Discover,
    Servers,
    Follows,
    Preferences,
    Devices,
    Stage,
    Search,
    Profile(Entity<ProfileView>),
    Thread(Entity<ThreadView>),
}

impl Page {
    fn same_kind(&self, other: &Page) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// The app view, for navigation started outside it, such as by a link in post text.
struct Navigator(WeakEntity<AppView>);

impl Global for Navigator {}

/// Show the profile of `pubkey`.
pub fn open_profile(pubkey: Pubkey, cx: &mut App) {
    navigate(cx, move |app, cx| app.show_profile(pubkey, cx));
}

/// Show the profile of `pubkey` from a link, which may name a device of the user's to
/// follow them through (`transport`).
pub fn open_profile_link(pubkey: Pubkey, transport: Option<Pubkey>, cx: &mut App) {
    navigate(cx, move |app, cx| {
        app.show_profile(pubkey, cx);
        if let (Some(transport), Page::Profile(profile)) = (transport, &app.page) {
            profile.update(cx, |profile, _| profile.set_transport_hint(transport));
        }
    });
}

/// Show the post `id` with its replies.
pub fn open_thread(id: Id, cx: &mut App) {
    navigate(cx, move |app, cx| app.show_thread(id, None, cx));
}

/// Show the post `id` of `author` from a link. A post that is not stored is asked for
/// from its author's device.
pub fn open_post_link(author: Pubkey, id: Id, cx: &mut App) {
    navigate(cx, move |app, cx| app.show_thread(id, Some(author), cx));
}

/// The user published `post`: show it in the feed and in every profile and thread it
/// belongs to.
pub fn posted(post: Post, cx: &mut App) {
    navigate(cx, move |app, cx| {
        for profile in app.profiles() {
            profile.update(cx, |profile, cx| profile.posted(&post, cx));
        }
        for thread in app.threads() {
            thread.update(cx, |thread, cx| thread.posted(&post, cx));
        }
        app.feed
            .update(cx, |feed, cx| feed.add_newer(vec![post], cx));
    });
}

/// Show the picture `attachment` over the whole window.
pub fn open_lightbox(attachment: MediaAttachment, cx: &mut App) {
    navigate(cx, move |app, cx| {
        let cache = app.cache.clone();
        let lightbox = cx.new(|cx| Lightbox::new(attachment, cache, cx));
        let events = cx.subscribe(
            &lightbox,
            |this, _, event: &LightboxEvent, cx| match event {
                LightboxEvent::Close => {
                    this.lightbox = None;
                    cx.notify();
                }
            },
        );
        app.lightbox = Some((lightbox, events));
        app.focus_lightbox = true;
        cx.notify();
    });
}

/// Show `scanner` over the whole window. Whoever opened it hides it with `close_scanner`
/// once it reports, which stops the camera.
pub fn show_scanner(scanner: Entity<Scanner>, cx: &mut App) {
    navigate(cx, move |app, cx| {
        app.scanner = Some(scanner);
        app.focus_scanner = true;
        cx.notify();
    });
}

/// Hide the scanner shown with `show_scanner`.
pub fn close_scanner(cx: &mut App) {
    navigate(cx, |app, cx| {
        app.scanner = None;
        cx.notify();
    });
}

/// Work out again whether Report is offered (`Cache::can_report`), after the server list
/// changed.
pub fn reload_reporting(cx: &mut App) {
    navigate(cx, |app, cx| {
        app.cache.update(cx, |cache, cx| cache.reload_reporting(cx))
    });
}

/// Ask again for the pictures the user's setting held back (`Cache::load_pictures`),
/// after the setting changed.
pub fn load_held_pictures(cx: &mut App) {
    navigate(cx, |app, cx| {
        app.cache
            .update(cx, |cache, cx| cache.load_held_pictures(cx))
    });
}

/// Load the home feed again from its newest page, after posts left it, and the results
/// of the search.
pub fn reload_feed(cx: &mut App) {
    navigate(cx, |app, cx| {
        // Called after a follow, unfollow, block or mute: the users offered for mentions
        // are the follows and followers.
        app.load_mention_users(cx);
        app.feed.update(cx, |feed, cx| feed.reload(cx));
        app.search.update(cx, |search, cx| search.search(cx));
    });
}

/// Read again the users offered for mentions (the follows and followers), after a follow.
pub fn reload_mention_users(cx: &mut App) {
    navigate(cx, |app, cx| app.load_mention_users(cx));
}

/// Show the search over the posts stored on the device, keeping the page to go back to.
pub fn open_search(cx: &mut App) {
    navigate(cx, |app, cx| {
        app.search.update(cx, |search, cx| search.open(cx));
        if !matches!(app.page, Page::Search) {
            app.go(Page::Search, cx);
        }
    });
}

/// Show the Messages page with the conversation with `pubkey` open.
pub fn open_conversation(pubkey: Pubkey, cx: &mut App) {
    navigate(cx, move |app, cx| app.show_conversation(pubkey, cx));
}

/// The user reposted `target`, or undid their repost of it: update the lists that show
/// the user's own posts.
pub fn reposts_changed(target: Id, reposted: bool, cx: &mut App) {
    navigate(cx, move |app, cx| {
        app.feed
            .update(cx, |feed, cx| feed.reposts_changed(&target, reposted, cx));
        for profile in app.profiles() {
            profile.update(cx, |profile, cx| {
                profile.reposts_changed(&target, reposted, cx)
            });
        }
    });
}

/// The user deleted their post `id`: take it out of the lists.
pub fn post_deleted(id: Id, cx: &mut App) {
    navigate(cx, move |app, cx| {
        app.feed.update(cx, |feed, cx| {
            if feed.posts_mut().remove(&id) {
                cx.notify();
            }
        });
        for profile in app.profiles() {
            profile.update(cx, |profile, cx| {
                if profile.posts_mut().remove(&id) {
                    cx.notify();
                }
            });
        }
        for thread in app.threads() {
            thread.update(cx, |thread, cx| {
                if thread.posts_mut().remove(&id) {
                    cx.notify();
                }
            });
        }
        app.search.update(cx, |search, cx| {
            if search.posts_mut().remove(&id) {
                cx.notify();
            }
        });
        app.activity
            .update(cx, |activity, cx| activity.post_deleted(&id, cx));
        app.cache
            .update(cx, |cache, cx| cache.post_deleted(&id, cx));
    });
}

/// Show the Servers page with its list of servers.
pub fn open_servers(cx: &mut App) {
    navigate(cx, |app, cx| {
        app.servers.update(cx, |servers, cx| servers.open(cx));
        if !matches!(app.page, Page::Servers) {
            app.go(Page::Servers, cx);
        }
    });
}

/// Show the devices of the identity, keeping the page to go back to.
pub fn open_devices(cx: &mut App) {
    navigate(cx, |app, cx| {
        if !matches!(app.page, Page::Devices) {
            app.go(Page::Devices, cx);
        }
    });
}

/// Show the stage page; with a `ticket`, its join field holds it.
pub fn open_stage(ticket: Option<String>, cx: &mut App) {
    let Some(app) = cx.try_global::<Navigator>().and_then(|n| n.0.upgrade()) else {
        return;
    };
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, cx| {
            app.update(cx, |app, cx| {
                if let Some(ticket) = ticket {
                    app.stage_view
                        .update(cx, |view, cx| view.set_ticket(ticket, window, cx));
                }
                if !matches!(app.page, Page::Stage) {
                    app.set_page(Page::Stage, cx);
                }
            })
        });
    });
}

/// Show the Follows page with its follow requests.
pub fn open_follow_requests(cx: &mut App) {
    navigate(cx, |app, cx| {
        app.follows
            .update(cx, |follows, cx| follows.set_tab(FollowsTab::Requests, cx));
        app.set_page(Page::Follows, cx);
    });
}

/// Return to the page shown before a profile or a thread.
pub fn go_back(cx: &mut App) {
    navigate(cx, AppView::back);
}

fn navigate(cx: &mut App, go: impl FnOnce(&mut AppView, &mut Context<AppView>) + 'static) {
    let Some(app) = cx.try_global::<Navigator>().and_then(|n| n.0.upgrade()) else {
        return;
    };
    // The caller may be running inside an update of a view that the app view contains.
    cx.defer(move |cx| app.update(cx, go));
}

/// The window: navigation on the left, the selected page on the right. Owns the loop that
/// applies the node's events and answers its confirmation requests.
pub struct AppView {
    page: Page,
    /// The pages to go back to, the latest last.
    history: Vec<Page>,
    /// Pages of posts that posts arrived for while they were hidden: read again once shown.
    stale_pages: HashSet<EntityId>,
    /// A scheduled reload of the shown posts' engagement.
    engagement_reload: Option<Task<()>>,
    cache: Entity<Cache>,
    feed: Entity<FeedView>,
    search: Entity<SearchView>,
    activity: Entity<ActivityView>,
    messages: Entity<MessagesView>,
    discover: Entity<DiscoverView>,
    servers: Entity<ServersView>,
    follows: Entity<FollowsView>,
    preferences: Entity<PreferencesView>,
    devices: Entity<DevicesView>,
    stage: Entity<StageModel>,
    stage_view: Entity<StageView>,
    stage_indicator: Entity<StageIndicator>,
    /// Shown instead of the app until the current terms are accepted.
    terms: Option<(Entity<TermsAcceptance>, Subscription)>,
    /// Shown in place of the feed while the user has no profile.
    welcome: Option<(Entity<WelcomeView>, Subscription)>,
    /// The call shown over the window.
    call: Option<Entity<CallView>>,
    /// Removes an ended call from the window a moment after it ended.
    _call_dismissal: Option<Task<()>>,
    /// A picture shown over the window.
    lightbox: Option<(Entity<Lightbox>, Subscription)>,
    /// The lightbox opened and is to take the keyboard focus.
    focus_lightbox: bool,
    /// The QR code scanner shown over the window.
    scanner: Option<Entity<Scanner>>,
    /// The scanner opened and is to take the keyboard focus.
    focus_scanner: bool,
    /// The More menu of the bottom navigation bar is open.
    more_open: bool,
    /// Focused while nothing else is, so that Escape (Back on Android) reaches `escape`:
    /// with no focus, GPUI hands keys only to the window's root element.
    focus: FocusHandle,
    /// The node's relay connection and counts, once read.
    status: Option<NodeStatus>,
    _status_poll: Task<()>,
    _events: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl AppView {
    pub fn new(
        mut node_messages: UnboundedReceiver<UiMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let cache = cx.new(Cache::new);
        let own = Node::global(cx).pubkey().clone();
        cache.update(cx, |cache, cx| cache.load_profiles([own], cx));
        let feed = cx.new(|cx| FeedView::new(cache.clone(), window, cx));
        let search = cx.new(|cx| SearchView::new(cache.clone(), window, cx));
        let activity = cx.new(|cx| ActivityView::new(cache.clone(), window, cx));
        let messages = cx.new(|cx| MessagesView::new(cache.clone(), window, cx));
        let discover = cx.new(|cx| DiscoverView::new(window, cx));
        let servers = cx.new(|cx| ServersView::new(window, cx));
        let follows = cx.new(|cx| FollowsView::new(cache.clone(), window, cx));
        let preferences = cx.new(|cx| PreferencesView::new(window, cx));
        let devices = cx.new(|_| DevicesView::new());
        let stage = cx.new(|cx| StageModel::new(cache.clone(), cx));
        stage.update(cx, |stage, cx| stage.refresh(cx)).detach();
        let stage_view = cx.new(|cx| StageView::new(stage.clone(), cache.clone(), window, cx));
        let stage_indicator = cx.new(|cx| StageIndicator::new(stage.clone(), cx));
        let events = cx.spawn_in(window, async move |this, cx| {
            while let Some(message) = node_messages.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.handle(message, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        if let Some(updates) = crate::updates::shared(cx) {
            cx.observe(&updates, |_, _, cx| cx.notify()).detach();
        }
        let navigator = Navigator(cx.weak_entity());
        cx.set_global(navigator);
        let node = Node::global(cx).clone();
        let status_poll = cx.spawn(async move |this, cx| {
            loop {
                let status = node.call(|state| async move { api::get_node_status(&state).await });
                // A failed read keeps the status shown.
                let read = status.await;
                let updated = this.update(cx, |this, cx| {
                    if let Ok(status) = read {
                        this.status = Some(status);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
                cx.background_executor().timer(STATUS_INTERVAL).await;
            }
        });
        let this = Self {
            page: Page::Feed,
            history: Vec::new(),
            stale_pages: HashSet::new(),
            engagement_reload: None,
            lightbox: None,
            focus_lightbox: false,
            scanner: None,
            focus_scanner: false,
            more_open: false,
            focus: cx.focus_handle(),
            status: None,
            _status_poll: status_poll,
            _subscriptions: vec![
                cx.observe(&cache, |_, _, cx| cx.notify()),
                // For the unread counts on the Activity and Messages buttons.
                cx.observe(&activity, |_, _, cx| cx.notify()),
                cx.observe(&messages, |_, _, cx| cx.notify()),
                // For the indicator and the live stage cards.
                cx.observe(&stage, |_, _, cx| cx.notify()),
            ],
            cache,
            feed,
            search,
            activity,
            messages,
            discover,
            servers,
            follows,
            preferences,
            devices,
            stage,
            stage_view,
            stage_indicator,
            terms: None,
            welcome: None,
            call: None,
            _call_dismissal: None,
            _events: events,
        };
        this.load_mention_users(cx);
        this.cache
            .update(cx, |cache, cx| cache.reload_reporting(cx));
        this.load_accent(cx);
        this.load_terms(cx);
        this.load_welcome(window, cx);
        this
    }

    /// Show the welcome page in place of the feed if the user has no profile.
    fn load_welcome(&self, window: &mut Window, cx: &mut Context<Self>) {
        let profile =
            Node::global(cx).call(|state| async move { api::get_my_profile(&state).await });
        cx.spawn_in(window, async move |this, cx| {
            match profile.await {
                Ok(Some(_)) => return,
                Ok(None) => {}
                Err(e) => log::warn!("loading the own profile: {e}"),
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let cache = this.cache.clone();
                let welcome = cx.new(|cx| WelcomeView::new(cache, window, cx));
                let subscription = cx.subscribe(&welcome, |this, _, _: &Finished, cx| {
                    this.welcome = None;
                    this.feed.update(cx, |feed, cx| feed.refresh(cx));
                    this.load_mention_users(cx);
                    this.cache
                        .update(cx, |cache, cx| cache.reload_reporting(cx));
                    cx.notify();
                });
                this.welcome = Some((welcome, subscription));
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask for the terms to be accepted unless the stored acceptance names the current
    /// ones. A failed read asks again.
    fn load_terms(&self, cx: &mut Context<Self>) {
        let accepted =
            Node::global(cx).call(|state| async move { api::get_terms_accepted(&state).await });
        cx.spawn(async move |this, cx| {
            let required = accepted.await.map_or(true, |accepted| {
                accepted.as_deref() != Some(legal::terms_version())
            });
            if !required {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                let acceptance = cx.new(|_| TermsAcceptance::new());
                let subscription = cx.subscribe(&acceptance, |this, _, _: &Accepted, cx| {
                    this.terms = None;
                    cx.notify();
                });
                this.terms = Some((acceptance, subscription));
                cx.notify();
            });
        })
        .detach();
    }

    /// Color the theme with the stored accent, or the default one.
    fn load_accent(&self, cx: &mut Context<Self>) {
        let stored =
            Node::global(cx).call(|state| async move { api::get_accent_color(&state).await });
        cx.spawn(async move |_, cx| {
            let name = stored.await.unwrap_or_else(|e| {
                log::warn!("loading the accent color: {e}");
                None
            });
            cx.update(|cx| accent::apply(name.as_deref().unwrap_or(""), cx));
        })
        .detach();
    }

    /// The page and the pages to go back to.
    fn pages(&self) -> impl Iterator<Item = &Page> {
        std::iter::once(&self.page).chain(&self.history)
    }

    fn profiles(&self) -> Vec<Entity<ProfileView>> {
        self.pages()
            .filter_map(|page| match page {
                Page::Profile(profile) => Some(profile.clone()),
                _ => None,
            })
            .collect()
    }

    fn threads(&self) -> Vec<Entity<ThreadView>> {
        self.pages()
            .filter_map(|page| match page {
                Page::Thread(thread) => Some(thread.clone()),
                _ => None,
            })
            .collect()
    }

    fn show_profile(&mut self, pubkey: Pubkey, cx: &mut Context<Self>) {
        if matches!(&self.page, Page::Profile(p) if p.read(cx).pubkey() == pubkey) {
            return;
        }
        let cache = self.cache.clone();
        let profile = cx.new(|cx| ProfileView::new(pubkey, cache, cx));
        self.go(Page::Profile(profile), cx);
    }

    /// Show the post `id`. With `author`, a post that is not stored is asked for from
    /// that user's device.
    fn show_thread(&mut self, id: Id, author: Option<Pubkey>, cx: &mut Context<Self>) {
        if matches!(&self.page, Page::Thread(t) if t.read(cx).id() == id) {
            return;
        }
        let cache = self.cache.clone();
        let thread = cx.new(|cx| ThreadView::new(id, author, cache, cx));
        self.go(Page::Thread(thread), cx);
    }

    /// Show `page`, keeping the current page to go back to.
    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.page, page);
        self.history.push(previous);
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
        self.page_changed(cx);
    }

    fn show_conversation(&mut self, pubkey: Pubkey, cx: &mut Context<Self>) {
        self.messages.update(cx, |messages, cx| {
            if messages.active() != Some(&pubkey) {
                messages.open(pubkey, cx);
            }
        });
        self.set_page(Page::Messages, cx);
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.page = self.history.pop().unwrap_or(Page::Feed);
        self.page_changed(cx);
    }

    /// Escape, which is Back on Android, when nothing over the page took it: close the
    /// More menu, else what the page has open (the profile form, a server's details, a
    /// step of the welcome), else the conversation filling a narrow window, else return
    /// to the previous page, else to the feed. Returns false on the feed with nothing to close,
    /// where Back leaves the app.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.more_open {
            self.more_open = false;
            cx.notify();
            return true;
        }
        let page_took_it = match &self.page {
            Page::Feed => self.welcome.as_ref().is_some_and(|(welcome, _)| {
                welcome.update(cx, |welcome, cx| welcome.escape(window, cx))
            }),
            Page::Profile(profile) => profile.update(cx, |profile, cx| profile.escape(window, cx)),
            Page::Servers => self.servers.update(cx, |servers, cx| servers.escape(cx)),
            _ => false,
        };
        if page_took_it {
            return true;
        }
        if matches!(self.page, Page::Messages)
            && self
                .messages
                .update(cx, |messages, cx| messages.close_if_narrow(window, cx))
        {
            return true;
        }
        if !self.history.is_empty() {
            self.back(cx);
            return true;
        }
        if matches!(self.page, Page::Feed) {
            return false;
        }
        self.set_page(Page::Feed, cx);
        true
    }

    /// The profile shown.
    #[cfg(test)]
    pub fn profile(&self) -> Option<Entity<ProfileView>> {
        match &self.page {
            Page::Profile(profile) => Some(profile.clone()),
            _ => None,
        }
    }

    #[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
    pub fn cache(&self) -> &Entity<Cache> {
        &self.cache
    }

    #[cfg(test)]
    pub fn feed(&self) -> &Entity<FeedView> {
        &self.feed
    }

    #[cfg(test)]
    pub fn activity(&self) -> &Entity<ActivityView> {
        &self.activity
    }

    #[cfg(test)]
    pub fn follows(&self) -> &Entity<FollowsView> {
        &self.follows
    }

    #[cfg(test)]
    pub fn search(&self) -> &Entity<SearchView> {
        &self.search
    }

    #[cfg(test)]
    pub fn discover(&self) -> &Entity<DiscoverView> {
        &self.discover
    }

    #[cfg(test)]
    pub fn servers(&self) -> &Entity<ServersView> {
        &self.servers
    }

    #[cfg(test)]
    pub fn preferences(&self) -> &Entity<PreferencesView> {
        &self.preferences
    }

    #[cfg(test)]
    pub fn devices(&self) -> &Entity<DevicesView> {
        &self.devices
    }

    #[cfg(test)]
    pub fn welcome(&self) -> Option<Entity<WelcomeView>> {
        self.welcome.as_ref().map(|(welcome, _)| welcome.clone())
    }

    /// The thread shown.
    #[cfg(test)]
    pub fn thread(&self) -> Option<Entity<ThreadView>> {
        match &self.page {
            Page::Thread(thread) => Some(thread.clone()),
            _ => None,
        }
    }

    /// Show the Messages page and return its view.
    #[cfg(test)]
    pub fn show_messages(&mut self, cx: &mut Context<Self>) -> Entity<MessagesView> {
        self.set_page(Page::Messages, cx);
        self.messages.clone()
    }

    /// Show a page of the navigation, forgetting the pages to go back to.
    fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.history.clear();
        self.page_changed(cx);
    }

    fn page_changed(&mut self, cx: &mut Context<Self>) {
        self.more_open = false;
        #[cfg(not(target_os = "ios"))]
        self.cache.update(cx, |cache, cx| cache.pause_players(cx));
        let shown = matches!(self.page, Page::Messages);
        self.messages
            .update(cx, |messages, cx| messages.set_shown(shown, cx));
        let shown = matches!(self.page, Page::Activity);
        self.activity
            .update(cx, |activity, cx| activity.set_shown(shown, cx));
        if let Some(id) = self.posts_page(&self.page)
            && self.stale_pages.remove(&id)
        {
            self.refresh_page(cx);
        }
        let shown = self.shown_post_ids(cx);
        self.cache
            .update(cx, |cache, cx| cache.load_stale_engagement(shown, cx));
        // Follows, mutes and blocks change on profiles too.
        match self.page {
            Page::Follows => self.follows.update(cx, |follows, cx| follows.reload(cx)),
            // Servers are added and removed on the Servers page.
            Page::Discover => self.discover.update(cx, |discover, cx| discover.reload(cx)),
            Page::Preferences => self
                .preferences
                .update(cx, |preferences, cx| preferences.reload(cx)),
            Page::Devices => self.devices.update(cx, |devices, cx| devices.open(cx)),
            _ => {}
        }
        cx.notify();
    }

    /// Offer the user's follows and followers, sorted by pubkey, for mentions in the
    /// composers.
    fn load_mention_users(&self, cx: &mut Context<Self>) {
        let node = Node::global(cx);
        let own = node.pubkey().clone();
        let lookup = node.call(|state| async move {
            let follows = api::get_follows(&state).await?;
            let followers = api::get_followers(&state).await?;
            Ok(follows
                .into_iter()
                .chain(followers)
                .map(|entry| entry.pubkey)
                .collect::<BTreeSet<_>>())
        });
        let cache = self.cache.clone();
        cx.spawn(async move |_, cx| {
            let users: Vec<Pubkey> = match lookup.await {
                Ok(users) => users.into_iter().filter(|pubkey| *pubkey != own).collect(),
                Err(e) => {
                    log::warn!("loading mention candidates: {e}");
                    return;
                }
            };
            cx.update(|cx| {
                cache.update(cx, |cache, cx| {
                    cache.load_profiles(users.clone(), cx);
                    cache.set_mention_users(users, cx);
                });
            });
        })
        .detach();
    }

    fn handle(&mut self, message: UiMessage, window: &mut Window, cx: &mut Context<Self>) {
        match message {
            UiMessage::Event(event) => self.apply(event, window, cx),
            UiMessage::Confirm(request, reply) => {
                let cancel = tr!("Cancel");
                let answer = window.prompt(
                    PromptLevel::Warning,
                    &request.title,
                    Some(&request.message),
                    &[request.confirm_label.as_str(), cancel.as_ref()],
                    cx,
                );
                cx.background_spawn(async move {
                    let _ = reply.send(answer.await == Ok(0));
                })
                .detach();
            }
            UiMessage::Restart => cx.restart(),
        }
    }

    /// Read the shown posts again after posts arrived, and the other pages of posts once
    /// they are shown again.
    fn refresh_posts(&mut self, cx: &mut Context<Self>) {
        self.refresh_page(cx);
        self.cache.update(cx, |cache, cx| cache.reload_missing(cx));
        let shown = self.posts_page(&self.page);
        let hidden: HashSet<EntityId> = std::iter::once(&Page::Feed)
            .chain(&self.history)
            .filter_map(|page| self.posts_page(page))
            .filter(|id| Some(*id) != shown)
            .collect();
        // Pages no longer in the history are gone.
        self.stale_pages.retain(|id| hidden.contains(id));
        self.stale_pages.extend(hidden);
        self.reload_engagement(cx);
    }

    /// The view of `page` if it is one of the pages of posts that are read again after
    /// posts arrived (`refresh_page`).
    fn posts_page(&self, page: &Page) -> Option<EntityId> {
        match page {
            Page::Feed => Some(self.feed.entity_id()),
            Page::Profile(profile) => Some(profile.entity_id()),
            Page::Thread(thread) => Some(thread.entity_id()),
            _ => None,
        }
    }

    /// Read the posts of the page shown again.
    fn refresh_page(&mut self, cx: &mut Context<Self>) {
        match self.page.clone() {
            Page::Feed => self.feed.update(cx, |feed, cx| feed.refresh(cx)),
            Page::Profile(profile) => profile.update(cx, |profile, cx| profile.refresh(cx)),
            Page::Thread(thread) => thread.update(cx, |thread, cx| thread.refresh(cx)),
            _ => {}
        }
    }

    /// The ids of the posts the page shows (`PostList::shown_ids`).
    fn shown_post_ids(&self, cx: &App) -> Vec<Id> {
        match &self.page {
            Page::Feed => self.feed.read(cx).posts().shown_ids(),
            Page::Search => self.search.read(cx).posts().shown_ids(),
            Page::Profile(profile) => profile.read(cx).posts().shown_ids(),
            Page::Thread(thread) => thread.read(cx).posts().shown_ids(),
            Page::Activity => self.activity.read(cx).shown_post_ids(),
            _ => Vec::new(),
        }
    }

    /// Load the engagement of the shown posts again, and that of the others once they are
    /// shown, after an event that may have changed any post's. Reloads requested within
    /// `ENGAGEMENT_RELOAD_DELAY` of each other run once.
    fn reload_engagement(&mut self, cx: &mut Context<Self>) {
        if self.engagement_reload.is_some() {
            return;
        }
        let timer = cx.background_executor().timer(ENGAGEMENT_RELOAD_DELAY);
        self.engagement_reload = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                this.engagement_reload = None;
                let shown = this.shown_post_ids(cx);
                this.cache
                    .update(cx, |cache, cx| cache.reload_engagement(shown, cx));
            });
        }));
    }

    fn apply(&mut self, event: AppEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            AppEvent::NotificationReceived => {
                self.activity
                    .update(cx, |activity, cx| activity.on_notification(cx));
            }
            AppEvent::FeedUpdated => self.refresh_posts(cx),
            AppEvent::MentionedInPost(post) => {
                if !(window.is_window_active() && matches!(self.page, Page::Activity)) {
                    notifications::mention(&post, cx);
                }
                self.refresh_posts(cx);
            }
            AppEvent::InteractionReceived(interaction) => {
                self.cache.update(cx, |cache, cx| {
                    cache.load_engagement([interaction.target_post_id], cx)
                });
            }
            AppEvent::InteractionDeleted { .. } => self.reload_engagement(cx),
            AppEvent::ProfileUpdated(pubkey) => {
                self.cache
                    .update(cx, |cache, cx| cache.reload_profile(pubkey, cx));
            }
            AppEvent::DmReceived {
                from,
                message,
                stranger,
                notify,
            } => {
                let reading = window.is_window_active() && self.messages.read(cx).is_open(&from);
                if notify && !reading {
                    notifications::message(from.clone(), &message, stranger, cx);
                }
                self.messages
                    .update(cx, |messages, cx| messages.on_received(from, message, cx));
            }
            AppEvent::DmDelivered { message_id } => {
                self.messages
                    .update(cx, |messages, cx| messages.on_delivered(&message_id, cx));
            }
            AppEvent::TypingIndicator { peer } => {
                self.messages
                    .update(cx, |messages, cx| messages.on_typing(&peer, cx));
            }
            AppEvent::DmFailed { peer, message_id } => {
                self.messages.update(cx, |messages, cx| {
                    messages.on_failed(&peer, &message_id, cx)
                });
            }
            AppEvent::DmRead { message_id } => {
                self.messages
                    .update(cx, |messages, cx| messages.on_read(&message_id, cx));
            }
            AppEvent::FollowerChanged(_) | AppEvent::NewFollower(_) => {
                self.load_mention_users(cx);
                self.follows
                    .update(cx, |follows, cx| follows.load_followers(cx));
            }
            AppEvent::FollowRequestReceived(from) => {
                if !(window.is_window_active() && matches!(self.page, Page::Follows)) {
                    notifications::follow_request(from, cx);
                }
                self.follows
                    .update(cx, |follows, cx| follows.load_requests(cx));
            }
            AppEvent::FollowAccessChanged(pubkey) => {
                for profile in self.profiles() {
                    profile.update(cx, |profile, cx| profile.access_changed(&pubkey, cx));
                }
            }
            AppEvent::DmSynced { peer, messages } => {
                self.messages
                    .update(cx, |m, cx| m.on_synced(peer, messages, cx));
            }
            AppEvent::CallState(event) => {
                if event.state != CallState::Incoming {
                    notifications::call_ended(&event.call_id, cx);
                } else if !window.is_window_active() {
                    notifications::incoming_call(event.peer_pubkey.clone(), &event.call_id, cx);
                }
                self.on_call(event, cx);
            }
            AppEvent::Stage(event) => self.stage.update(cx, |stage, cx| stage.apply(event, cx)),
            AppEvent::StageAnnounced {
                stage_id,
                title,
                ticket,
                host_pubkey,
                started_at,
            } => {
                let live = LiveStage::new(stage_id, title, ticket, host_pubkey, started_at);
                self.stage
                    .update(cx, |stage, cx| stage.record_announcement(live, cx));
            }
            AppEvent::StageEndedRemote(stage_id) => {
                self.stage
                    .update(cx, |stage, cx| stage.record_end(stage_id, cx));
            }
            AppEvent::LinkedDevicesChanged => {
                self.devices.update(cx, |devices, cx| devices.reload(cx));
            }
            AppEvent::DeviceLinkProgress(progress) => {
                self.devices.update(cx, |devices, cx| {
                    devices.on_link_progress(progress, window, cx)
                });
            }
            AppEvent::DeviceLinkCode(code) => {
                self.devices
                    .update(cx, |devices, cx| devices.on_link_code(code, cx));
            }
        }
    }

    /// Show the call of `event` in its new state; an ended or failed call is removed a
    /// moment later.
    fn on_call(&mut self, event: CallEvent, cx: &mut Context<Self>) {
        let shown = self
            .call
            .clone()
            .filter(|call| call.read(cx).call_id() == event.call_id);
        match shown {
            Some(call) => call.update(cx, |call, cx| call.set_state(event.state, cx)),
            None => {
                let cache = self.cache.clone();
                let (call_id, peer) = (event.call_id.clone(), event.peer_pubkey.clone());
                self.call = Some(cx.new(|cx| CallView::new(call_id, peer, event.state, cache, cx)));
            }
        }
        if matches!(event.state, CallState::Ended | CallState::Failed) {
            let call_id = event.call_id;
            self._call_dismissal = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(call::END_DISPLAY).await;
                let _ = this.update(cx, |this, cx| {
                    if this
                        .call
                        .as_ref()
                        .is_some_and(|call| call.read(cx).call_id() == call_id)
                    {
                        this.call = None;
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn call(&self) -> Option<Entity<CallView>> {
        self.call.clone()
    }

    #[cfg(test)]
    pub fn stage(&self) -> &Entity<StageModel> {
        &self.stage
    }

    #[cfg(test)]
    pub fn stage_view(&self) -> &Entity<StageView> {
        &self.stage_view
    }

    fn nav_button(
        &self,
        id: &'static str,
        label: SharedString,
        page: Page,
        cx: &mut Context<Self>,
    ) -> Button {
        let active = self.page.same_kind(&page);
        let button = Button::new(id)
            .label(label)
            .on_click(cx.listener(move |this, _, _, cx| this.set_page(page.clone(), cx)));
        if active {
            button.primary()
        } else {
            button.ghost()
        }
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.content(window, cx);
        // Without server-side decorations (GNOME on Wayland), the app draws the title
        // bar and its window controls. The bar has no title: the sidebar and the narrow
        // header show the app's name.
        if !matches!(window.window_decorations(), Decorations::Client { .. }) {
            return content;
        }
        v_flex()
            .size_full()
            .child(TitleBar::new())
            .child(div().flex_1().w_full().min_h_0().child(content))
            .into_any_element()
    }
}

impl AppView {
    /// The page, the navigation and the overlays.
    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let lightbox = self.lightbox.as_ref().map(|(lightbox, _)| lightbox.clone());
        if let Some(lightbox) = lightbox.as_ref().filter(|_| self.focus_lightbox) {
            self.focus_lightbox = false;
            let focus = lightbox.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        }
        let scanner = self.scanner.clone();
        if let Some(scanner) = scanner.as_ref().filter(|_| self.focus_scanner) {
            self.focus_scanner = false;
            let focus = scanner.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        }
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        let theme = cx.theme();
        // Clear of the system bars, display cutouts and the soft keyboard on mobile.
        let insets = window.insets().effective();
        let root = div()
            .relative()
            .size_full()
            .pt(insets.top)
            .pr(insets.right)
            .pb(insets.bottom)
            .pl(insets.left)
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.escape(window, cx) {
                    cx.stop_propagation();
                }
            }));
        if let Some((acceptance, _)) = &self.terms {
            return root.child(acceptance.clone()).into_any_element();
        }
        let page = self.page_area(cx);
        let root = if window.viewport_size().width < NARROW_WIDTH.to_pixels(window.rem_size()) {
            self.narrow_layout(root, page, window, cx)
        } else {
            root.child(self.wide_layout(page, window, cx))
        };
        root.children(lightbox)
            .children(self.call.clone())
            .children(scanner)
            .into_any_element()
    }

    /// The current page under the relay banner, the update notice and the stage indicator.
    fn page_area(&self, cx: &mut Context<Self>) -> Div {
        // The welcome page protects its phrase steps while it is drawn, which it is only
        // in place of the feed: on another page, or once it is gone, it holds nothing.
        if !matches!(self.page, Page::Feed) || self.welcome.is_none() {
            crate::sensitive::hold(crate::sensitive::Holder::Welcome, false, cx);
        }
        let theme = cx.theme();
        let indicator = (!matches!(self.page, Page::Stage)
            && self.stage_indicator.read(cx).shown(cx))
        .then(|| self.stage_indicator.clone());
        let page = match &self.page {
            Page::Feed => match &self.welcome {
                Some((welcome, _)) => welcome.clone().into_any_element(),
                None => v_flex()
                    .size_full()
                    .children(stage::live_cards(self.stage.read(cx), cx))
                    .child(div().flex_1().w_full().min_h_0().child(self.feed.clone()))
                    .into_any_element(),
            },
            Page::Activity => self.activity.clone().into_any_element(),
            Page::Messages => self.messages.clone().into_any_element(),
            Page::Discover => self.discover.clone().into_any_element(),
            Page::Servers => self.servers.clone().into_any_element(),
            Page::Follows => self.follows.clone().into_any_element(),
            Page::Preferences => self.preferences.clone().into_any_element(),
            Page::Devices => self.devices.clone().into_any_element(),
            Page::Stage => self.stage_view.clone().into_any_element(),
            Page::Search => self.search.clone().into_any_element(),
            Page::Profile(profile) => profile.clone().into_any_element(),
            Page::Thread(thread) => thread.clone().into_any_element(),
        };
        let danger = theme.danger;
        let banner = self
            .status
            .as_ref()
            .filter(|status| !status.has_relay)
            .map(|_| {
                h_flex()
                    .id("relay-banner")
                    .test_support()
                    .w_full()
                    .flex_none()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .items_center()
                    .bg(danger.opacity(0.12))
                    .border_b_1()
                    .border_color(danger.opacity(0.4))
                    .text_color(danger)
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(status_dot(false, cx))
                    .child(tr!(
                        "Relay disconnected \u{2014} messages and sync may not work"
                    ))
            });
        v_flex()
            .size_full()
            .children(banner)
            .children(crate::updates::notice(cx))
            .children(indicator)
            .child(div().flex_1().w_full().min_h_0().child(page))
    }

    /// A narrow window: five pages in a bar below the page, and the user's profile,
    /// Follows and Preferences in its More menu, which opens over `root`.
    fn narrow_layout(&self, root: Div, page: Div, window: &Window, cx: &mut Context<Self>) -> Div {
        let own = Node::global(cx).pubkey().clone();
        let unread = self.messages.read(cx).unread();
        let unread_notifications = self.activity.read(cx).unread() as usize;
        let own_profile = self.own_profile_listener(own.clone(), cx);
        let theme = cx.theme();
        let insets = window.insets().effective();
        let rem = window.rem_size();
        let header = h_flex()
            .w_full()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .items_center()
            .child(app_title().flex_1().min_w_0().truncate())
            .children(self.status.as_ref().map(|status| {
                let label = if status.has_relay {
                    tr!("Relay connected")
                } else {
                    tr!("No relay connection")
                };
                div()
                    .id("relay-dot")
                    .test_support()
                    .p_1()
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                    .child(status_dot(status.has_relay, cx))
            }));
        let own_page = matches!(&self.page, Page::Profile(p) if p.read(cx).pubkey() == own);
        let more_active = own_page || matches!(self.page, Page::Follows | Page::Preferences);
        let (active, muted, badge) = (theme.primary, theme.muted_foreground, theme.red);
        let tab = |id: &'static str, label: SharedString, icon: Icon, on: bool, count| {
            let color = if on { active } else { muted };
            v_flex()
                .id(id)
                .test_support()
                .flex_1()
                .min_w_0()
                .h_full()
                .gap_0p5()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_xs()
                .text_color(color)
                .child(count_badge(
                    id,
                    count,
                    badge,
                    icon.size_5().text_color(color),
                ))
                .child(div().max_w_full().truncate().child(label))
        };
        let page_tab = |id, label, icon: Icon, target: Page, count| {
            tab(id, label, icon, self.page.same_kind(&target), count)
                .on_click(cx.listener(move |this, _, _, cx| this.set_page(target.clone(), cx)))
        };
        let bar = h_flex()
            .w_full()
            .h(TAB_BAR_HEIGHT)
            .flex_none()
            .bg(theme.sidebar)
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(page_tab(
                "nav-feed",
                tr!("Feed"),
                Icon::new(assets::IconName::House),
                Page::Feed,
                0,
            ))
            .child(page_tab(
                "nav-activity",
                tr!("Activity"),
                Icon::new(IconName::Bell),
                Page::Activity,
                unread_notifications,
            ))
            .child(page_tab(
                "nav-messages",
                tr!("Messages"),
                Icon::new(assets::IconName::MessageCircle),
                Page::Messages,
                unread,
            ))
            .child(page_tab(
                "nav-discover",
                tr!("Discover"),
                Icon::new(assets::IconName::Compass),
                Page::Discover,
                0,
            ))
            .child(page_tab(
                "nav-stage",
                tr!("Stage"),
                Icon::new(assets::IconName::Radio),
                Page::Stage,
                0,
            ))
            .child(
                tab(
                    "nav-more",
                    tr!("More"),
                    Icon::new(IconName::Ellipsis),
                    more_active,
                    0,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.more_open = !this.more_open;
                    cx.notify();
                })),
            );
        let item = |id: &'static str, label: SharedString, icon: Icon, on: bool| {
            h_flex()
                .id(id)
                .test_support()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_md()
                .items_center()
                .cursor_pointer()
                .text_color(if on { active } else { theme.foreground })
                .hover(|style| style.bg(theme.secondary))
                .child(icon.size_4())
                .child(label)
        };
        let more = self.more_open.then(|| {
            v_flex()
                .id("more-menu")
                .test_support()
                .absolute()
                .right(insets.right + rems(0.5).to_pixels(rem))
                .bottom(insets.bottom + (TAB_BAR_HEIGHT + rems(0.25)).to_pixels(rem))
                .min_w(rems(11.25))
                .p_1()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .occlude()
                .child(
                    item(
                        "nav-profile",
                        tr!("Profile"),
                        Icon::new(IconName::User),
                        own_page,
                    )
                    .on_click(own_profile),
                )
                .child(
                    item(
                        "nav-follows",
                        tr!("Follows"),
                        Icon::new(assets::IconName::Users),
                        matches!(self.page, Page::Follows),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.set_page(Page::Follows, cx))),
                )
                .child(
                    item(
                        "nav-preferences",
                        tr!("Preferences"),
                        Icon::new(IconName::Settings),
                        matches!(self.page, Page::Preferences),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.set_page(Page::Preferences, cx))),
                )
        });
        root.child(
            v_flex()
                .size_full()
                .child(header)
                .child(div().flex_1().w_full().min_h_0().child(page))
                .child(bar),
        )
        // Over the page, not the bar, whose tabs close the menu as they open a page.
        .when(self.more_open, |root| {
            root.child(
                div()
                    .id("more-backdrop")
                    .test_support()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom(insets.bottom + TAB_BAR_HEIGHT.to_pixels(rem))
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.more_open = false;
                        cx.notify();
                    })),
            )
        })
        .children(more)
    }

    /// A wide window: the navigation in a sidebar, and live stages beside the page if
    /// there is room.
    fn wide_layout(&mut self, page: Div, window: &Window, cx: &mut Context<Self>) -> Div {
        let own = Node::global(cx).pubkey().clone();
        let feed_button = self.nav_button("nav-feed", tr!("Feed"), Page::Feed, cx);
        let activity_button = self.nav_button("nav-activity", tr!("Activity"), Page::Activity, cx);
        let messages_button = self.nav_button("nav-messages", tr!("Messages"), Page::Messages, cx);
        let discover_button = self.nav_button("nav-discover", tr!("Discover"), Page::Discover, cx);
        let follows_button = self.nav_button("nav-follows", tr!("Follows"), Page::Follows, cx);
        let stage_button = self.nav_button("nav-stage", tr!("Stage"), Page::Stage, cx);
        let preferences_button =
            self.nav_button("nav-preferences", tr!("Preferences"), Page::Preferences, cx);
        let unread = self.messages.read(cx).unread();
        let unread_notifications = self.activity.read(cx).unread() as usize;
        let own_profile = self.own_profile_listener(own.clone(), cx);
        let theme = cx.theme();
        let cache = self.cache.read(cx);
        let rem = window.rem_size();
        let sidebar = v_flex()
            .w(rems(13.75))
            .h_full()
            .gap_1()
            .p_3()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(app_title().pb_3())
            .child(feed_button.w_full())
            .child(count_at_end(
                "sidebar-activity",
                unread_notifications,
                theme.red,
                activity_button.w_full(),
            ))
            .child(count_at_end(
                "sidebar-messages",
                unread,
                theme.red,
                messages_button.w_full(),
            ))
            .child(discover_button.w_full())
            .child(follows_button.w_full())
            .child(stage_button.w_full())
            .child(preferences_button.w_full())
            .child(div().flex_1())
            .child(
                h_flex()
                    .id("own-profile")
                    .test_support()
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .on_click(own_profile)
                    .child(avatar(cache, &own).scaled(Size::Small))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(cache.display_name(&own)))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(short_id(&own).to_string()),
                            ),
                    ),
            )
            .children(self.status.as_ref().map(|status| {
                let tooltip = if status.has_relay {
                    tr!(
                        "Relay connected | {following} following | {followers} follower(s)",
                        following = status.follow_count,
                        followers = status.follower_count
                    )
                } else {
                    tr!("No relay connection")
                };
                h_flex()
                    .id("relay-status")
                    .test_support()
                    .pt_2()
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                    .child(status_dot(status.has_relay, cx))
                    .child(if status.has_relay {
                        tr!("Connected")
                    } else {
                        tr!("Disconnected")
                    })
            }));
        let panel = (window.viewport_size().width >= WIDE_WIDTH.to_pixels(rem))
            .then(|| stage::live_panel(self.stage.read(cx), cx))
            .flatten();
        h_flex()
            .size_full()
            .child(sidebar)
            .child(div().flex_1().h_full().min_w_0().child(page))
            .children(panel)
    }

    /// A click handler that opens the local user's profile.
    fn own_profile_listener(
        &self,
        own: Pubkey,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _: &ClickEvent, _, cx| this.show_profile(own.clone(), cx))
    }
}

/// The app's name, at the top of the navigation.
fn app_title() -> Div {
    div()
        .text_lg()
        .font_weight(FontWeight::BOLD)
        .child("Proscenium")
}

/// The dot that shows whether the node has a relay connection.
fn status_dot(connected: bool, cx: &App) -> Div {
    let theme = cx.theme();
    div().size_2().flex_none().rounded_full().bg(if connected {
        theme.success
    } else {
        theme.danger
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::composer::ComposeTarget;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AnyWindowHandle, Bounds, Pixels, Point, ScrollDelta, SharedString, Size, TestAppContext,
        Tiling, WindowBounds, WindowOptions, point, px, size,
    };
    use protocol::test_util::*;

    /// Open the app's window, fed by `node_messages`.
    pub fn open(
        cx: &mut TestAppContext,
        node_messages: UnboundedReceiver<UiMessage>,
    ) -> (AnyWindowHandle, Entity<AppView>) {
        open_sized(cx, node_messages, size(px(1000.), px(800.)))
    }

    /// Open the app's window at `window_size`.
    pub fn open_sized(
        cx: &mut TestAppContext,
        node_messages: UnboundedReceiver<UiMessage>,
        window_size: Size<Pixels>,
    ) -> (AnyWindowHandle, Entity<AppView>) {
        let opening = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: window_size,
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| AppView::new(node_messages, window, cx))
            })
        });
        crate::opened(opening, cx)
    }

    /// Whether the next frame of `window` shows the element `id`.
    pub fn shows(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> bool {
        let id = SharedString::from(id.to_string());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .expect("app window")
    }

    /// Scroll `scroller` until the element `id` is wholly inside it and the window.
    pub fn reveal(window: AnyWindowHandle, scroller: &str, id: &str, cx: &mut TestAppContext) {
        let (scroller, id) = (
            SharedString::from(scroller.to_string()),
            SharedString::from(id.to_string()),
        );
        for _ in 0..50 {
            // Pixels to scroll the content down by: positive while the element is above.
            let delta = cx
                .update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    let area = window.find(scroller.clone()).bounds();
                    let bottom = area.bottom().min(window.viewport_size().height);
                    let element = window.find(id.clone()).bounds();
                    if element.top() < area.top() {
                        px(150.)
                    } else if element.bottom() > bottom {
                        px(-150.)
                    } else {
                        px(0.)
                    }
                })
                .expect("app window");
            if delta == px(0.) {
                return;
            }
            cx.update_window(window, |_, window, cx| {
                window.scroll(
                    scroller.clone(),
                    ScrollDelta::Pixels(point(px(0.), delta)),
                    cx,
                )
            })
            .expect("app window");
            cx.run_until_parked();
        }
        panic!("{id} did not scroll into view");
    }

    pub fn click(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) {
        let id = SharedString::from(id.to_string());
        cx.update_window(window, |_, window, cx| window.click(id, cx))
            .expect("app window");
    }

    /// Open the menu of the other actions of the post `card`.
    pub fn open_menu(window: AnyWindowHandle, card: &Id, cx: &mut TestAppContext) {
        click(window, &format!("more-{card}"), cx);
        cx.run_until_parked();
    }

    /// A status with or without a relay connection.
    fn status(has_relay: bool) -> NodeStatus {
        NodeStatus {
            node_id: pk("node"),
            has_relay,
            relay_url: has_relay.then(|| "https://relay.example/".into()),
            follow_count: 2,
            follower_count: 1,
        }
    }

    /// The node's status is read at startup. Without a relay, the sidebar says
    /// Disconnected and a banner warns above the page; with one, only the sidebar row shows.
    #[gpui_kit::test]
    fn the_relay_connection_shows_in_the_sidebar_and_a_banner(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        wait_until(cx, |cx| app.read_with(cx, |app, _| app.status.is_some()));
        assert!(shows(window, "relay-status", cx));

        app.update(cx, |app, cx| {
            app.status = Some(status(false));
            cx.notify();
        });
        assert!(shows(window, "relay-banner", cx));
        assert!(shows(window, "relay-status", cx));

        app.update(cx, |app, cx| {
            app.status = Some(status(true));
            cx.notify();
        });
        assert!(!shows(window, "relay-banner", cx));
        assert!(shows(window, "relay-status", cx));
    }

    /// The app draws a title bar with window controls only while the window has no
    /// server-side decorations.
    #[gpui_kit::test]
    fn a_client_decorated_window_shows_a_title_bar(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let (window, _) = open(cx, node.take_events());
        assert!(!shows(window, "title-bar", cx));

        let tiling = Tiling::default();
        cx.simulate_window_decorations_change(window, Decorations::Client { tiling });
        assert!(shows(window, "title-bar", cx));
        assert!(shows(window, "close", cx));

        cx.simulate_window_decorations_change(window, Decorations::Server);
        assert!(!shows(window, "title-bar", cx));
    }

    #[gpui_kit::test]
    fn a_narrow_window_shows_the_relay_connection_in_its_header(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open_sized(cx, node.take_events(), size(px(400.), px(700.)));
        wait_until(cx, |cx| app.read_with(cx, |app, _| app.status.is_some()));
        app.update(cx, |app, cx| {
            app.status = Some(status(false));
            cx.notify();
        });
        assert!(shows(window, "relay-dot", cx));
        assert!(shows(window, "relay-banner", cx));
        assert!(!shows(window, "relay-status", cx));

        app.update(cx, |app, cx| {
            app.status = Some(status(true));
            cx.notify();
        });
        assert!(shows(window, "relay-dot", cx));
        assert!(!shows(window, "relay-banner", cx));
    }

    /// A narrow window has five pages in a bar along the bottom, and the others in its
    /// More menu.
    #[gpui_kit::test]
    fn a_narrow_window_navigates_from_a_bottom_bar(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open_sized(cx, node.take_events(), size(px(400.), px(700.)));
        wait_until(cx, |cx| shows(window, "nav-more", cx));
        let bounds = |id: &str, cx: &mut TestAppContext| {
            let id = SharedString::from(id.to_string());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).bounds()
            })
            .expect("app window")
        };
        let tabs = [
            "nav-feed",
            "nav-activity",
            "nav-messages",
            "nav-discover",
            "nav-stage",
            "nav-more",
        ];
        let mut left = px(0.);
        for tab in tabs {
            let tab = bounds(tab, cx);
            assert_eq!(tab.bottom(), px(700.), "along the bottom");
            assert!(tab.left() >= left, "in order");
            left = tab.right();
        }
        assert!(left <= px(400.));
        for hidden in [
            "nav-profile",
            "nav-follows",
            "nav-preferences",
            "own-profile",
        ] {
            assert!(!shows(window, hidden, cx), "{hidden}");
        }

        click(window, "nav-more", cx);
        wait_until(cx, |cx| shows(window, "more-menu", cx));
        assert!(bounds("more-menu", cx).bottom() <= bounds("nav-more", cx).top());
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| shows(window, "preferences-page", cx));
        assert!(!shows(window, "more-menu", cx));

        // The backdrop closes the menu; so does the More tab, and any tab.
        click(window, "nav-more", cx);
        wait_until(cx, |cx| shows(window, "more-backdrop", cx));
        click(window, "more-backdrop", cx);
        wait_until(cx, |cx| !shows(window, "more-menu", cx));
        click(window, "nav-more", cx);
        wait_until(cx, |cx| shows(window, "more-menu", cx));
        click(window, "nav-more", cx);
        wait_until(cx, |cx| !shows(window, "more-menu", cx));
        click(window, "nav-more", cx);
        wait_until(cx, |cx| shows(window, "more-menu", cx));
        click(window, "nav-stage", cx);
        wait_until(cx, |cx| shows(window, "stage-landing", cx));
        assert!(!shows(window, "more-menu", cx));

        click(window, "nav-more", cx);
        wait_until(cx, |cx| shows(window, "nav-follows", cx));
        click(window, "nav-follows", cx);
        wait_until(cx, |cx| shows(window, "follows-list", cx));
        click(window, "nav-more", cx);
        wait_until(cx, |cx| shows(window, "nav-profile", cx));
        click(window, "nav-profile", cx);
        wait_until(cx, |cx| shows(window, "profile-name", cx));
        assert!(!shows(window, "more-menu", cx));
        app.read_with(cx, |app, cx| {
            let shown = app.profile().map(|p| p.read(cx).pubkey().clone());
            assert_eq!(shown, Some(node.pubkey()));
        });

        // Back (Escape) closes the menu, then returns to the page before, then to the
        // feed, where it leaves the app.
        click(window, "nav-more", cx);
        wait_until(cx, |cx| shows(window, "more-menu", cx));
        cx.simulate_keystrokes(window, "escape");
        wait_until(cx, |cx| !shows(window, "more-menu", cx));
        assert!(shows(window, "profile-name", cx));
        cx.update(|cx| open_profile(pk("someone"), cx));
        cx.run_until_parked();
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        app.read_with(cx, |app, cx| {
            let shown = app.profile().map(|p| p.read(cx).pubkey().clone());
            assert_eq!(shown, Some(node.pubkey()));
        });
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        app.read_with(cx, |app, _| assert!(matches!(app.page, Page::Follows)));
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        app.read_with(cx, |app, _| assert!(matches!(app.page, Page::Feed)));
        app.update(cx, |app, cx| app.set_page(Page::Search, cx));
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        app.read_with(cx, |app, _| assert!(matches!(app.page, Page::Feed)));
    }

    #[gpui_kit::test]
    fn authors_and_the_own_avatar_open_profiles_and_back_returns(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let post =
            node.run(
                |state| async move { api::create_post(&state, api::NewPost::text("hello")).await },
            );
        let (window, app) = open(cx, node.take_events());
        let author = format!("author-{}", post.id);
        wait_until(cx, |cx| shows(window, &author, cx));

        click(window, &author, cx);
        wait_until(cx, |cx| shows(window, "profile-name", cx));
        app.read_with(cx, |app, cx| {
            let shown = app.profile().map(|p| p.read(cx).pubkey().clone());
            assert_eq!(shown, Some(node.pubkey()));
        });
        cx.update(go_back);
        cx.run_until_parked();
        app.read_with(cx, |app, _| assert!(matches!(app.page, Page::Feed)));

        app.update(cx, |app, cx| app.set_page(Page::Messages, cx));
        click(window, "own-profile", cx);
        wait_until(cx, |cx| shows(window, "profile-name", cx));
        cx.update(go_back);
        cx.run_until_parked();
        app.read_with(cx, |app, _| assert!(matches!(app.page, Page::Messages)));
    }

    #[gpui_kit::test]
    fn a_hidden_feed_is_read_again_once_shown(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let (window, app) = open(cx, node.take_events());
        let feed_ids = |cx: &mut TestAppContext| {
            app.read_with(cx, |app, cx| {
                let feed = app.feed.read(cx);
                let posts = feed.posts();
                posts
                    .posts()
                    .iter()
                    .map(|p| p.id.clone())
                    .collect::<Vec<_>>()
            })
        };
        cx.update(|cx| open_profile(node.pubkey(), cx));
        wait_until(cx, |cx| shows(window, "profile-name", cx));

        let post = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("From Bea")).await
        });
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        // The feed is not shown, so it is not read.
        assert!(!feed_ids(cx).contains(&post.id));

        cx.update(go_back);
        wait_until(cx, |cx| feed_ids(cx).contains(&post.id));
        let cache = app.read_with(cx, |app, _| app.cache.clone());
        wait_until(cx, |cx| {
            cache.read_with(cx, |cache, _| cache.engagement(&post.id).is_some())
        });
    }

    #[gpui_kit::test]
    fn message_on_a_profile_opens_the_conversation(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let (window, app) = open(cx, node.take_events());
        let stranger = pk("stranger");
        cx.update(|cx| open_profile(stranger.clone(), cx));
        wait_until(cx, |cx| shows(window, "profile-name", cx));

        cx.update(|cx| open_conversation(stranger.clone(), cx));
        wait_until(cx, |cx| shows(window, "dm-peer", cx));
        app.read_with(cx, |app, cx| {
            assert!(matches!(app.page, Page::Messages));
            assert_eq!(app.messages.read(cx).active(), Some(&stranger));
        });
    }

    #[gpui_kit::test]
    fn messages_received_elsewhere_count_as_unread_until_the_conversation_is_shown(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.befriend(&peer);
        let (window, app) = open(cx, node.take_events());
        cx.update_window(window, |_, window, _| window.activate_window())
            .expect("app window");
        let unread =
            |cx: &mut TestAppContext| app.read_with(cx, |app, cx| app.messages.read(cx).unread());

        let to = node.pubkey();
        peer.run(
            move |state| async move { api::send_dm(&state, to, "Hi".into(), None, None).await },
        );
        wait_until(cx, |cx| unread(cx) == 1);
        // The Feed page is shown, so the message stays unread.
        cx.run_until_parked();
        assert_eq!(unread(cx), 1);

        cx.update(|cx| open_conversation(peer.pubkey(), cx));
        wait_until(cx, |cx| unread(cx) == 0);
    }

    #[gpui_kit::test]
    fn likes_reposts_and_bookmarks_on_a_peers_post(cx: &mut TestAppContext) {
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
        let (window, app) = open(cx, node.take_events());
        let cache = app.read_with(cx, |app, _| app.cache.clone());
        let id = post.id.clone();
        let state = move |cx: &mut TestAppContext| {
            cache.read_with(cx, |cache, _| {
                cache
                    .engagement(&id)
                    .filter(|_| !cache.is_acting(&id))
                    .map(|e| {
                        (
                            e.counts.likes,
                            e.counts.reposts,
                            e.counts.reposted_by_me,
                            e.bookmarked,
                        )
                    })
            })
        };
        let (like, repost, bookmark) = (
            format!("like-{}", post.id),
            format!("repost-{}", post.id),
            format!("bookmark-{}", post.id),
        );
        wait_until(cx, |cx| shows(window, &like, cx));
        assert_eq!(state(cx), Some((0, 0, false, false)));
        // The menu of someone else's post has Copy link, not Delete.
        open_menu(window, &post.id, cx);
        assert!(shows(window, &format!("link-{}", post.id), cx));
        assert!(!shows(window, &format!("delete-{}", post.id), cx));
        open_menu(window, &post.id, cx);
        assert!(!shows(window, &format!("link-{}", post.id), cx));

        click(window, &like, cx);
        wait_until(cx, |cx| state(cx) == Some((1, 0, false, false)));
        let peer_likes = |peer: &TestNode| {
            let id = post.id.clone();
            peer.run(move |state| async move { api::get_post_counts(&state, id).await })
                .likes
        };
        wait_until(cx, |_| peer_likes(&peer) == 1);

        // The repost is in the feed until it is undone, next to its post, which shows for
        // both.
        click(window, &repost, cx);
        wait_until(cx, |cx| state(cx) == Some((1, 1, true, false)));
        let (own, target) = (node.pubkey(), post.id.clone());
        let reposts = node.run(move |state| async move {
            let feed = api::get_feed(&state, None, None, None).await?;
            Ok(feed
                .into_iter()
                .filter(|p| p.author == own && p.quote_of.as_ref() == Some(&target))
                .collect::<Vec<_>>())
        });
        let feed = app.read_with(cx, |app, _| app.feed.clone());
        let in_feed = |cx: &mut TestAppContext| {
            feed.read_with(cx, |feed, _| {
                let posts = crate::post_list::PostListOwner::posts(feed);
                (posts.len(), posts.visible_len())
            })
        };
        wait_until(cx, |cx| in_feed(cx) == (2, 1));
        assert!(!shows(window, &format!("author-{}", reposts[0].id), cx));
        assert!(shows(window, &repost, cx));
        click(window, &repost, cx);
        wait_until(cx, |cx| state(cx) == Some((1, 0, false, false)));
        wait_until(cx, |cx| in_feed(cx) == (1, 1));

        click(window, &bookmark, cx);
        wait_until(cx, |cx| state(cx) == Some((1, 0, false, true)));
        click(window, &like, cx);
        wait_until(cx, |cx| state(cx) == Some((0, 0, false, true)));
        wait_until(cx, |_| peer_likes(&peer) == 0);
    }

    #[gpui_kit::test]
    fn replies_and_quotes_are_written_under_the_post(cx: &mut TestAppContext) {
        use crate::post_list::PostListOwner;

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
        let (window, app) = open(cx, node.take_events());
        let feed = app.read_with(cx, |app, _| app.feed.clone());
        let composer = |cx: &mut TestAppContext| {
            feed.read_with(cx, |feed, cx| {
                feed.posts()
                    .composer()
                    .and_then(|c| c.read(cx).target().cloned())
            })
        };
        let act = |cx: &mut TestAppContext, action: &dyn Fn(&mut Window, &mut App)| {
            cx.update_window(window, |_, window, cx| action(window, cx))
                .expect("app window");
            cx.run_until_parked();
        };
        let (reply, quote) = (format!("reply-{}", post.id), format!("quote-{}", post.id));
        wait_until(cx, |cx| shows(window, &reply, cx));

        // Reply opens a composer under the post; a second click closes it.
        click(window, &reply, cx);
        cx.run_until_parked();
        let replying = ComposeTarget::Reply {
            id: post.id.clone(),
            author: peer.pubkey(),
        };
        assert!(composer(cx) == Some(replying.clone()));
        click(window, &reply, cx);
        cx.run_until_parked();
        assert!(composer(cx).is_none());

        click(window, &reply, cx);
        cx.run_until_parked();
        assert!(shows(window, "cancel-compose", cx));
        act(cx, &|window, cx| window.input("Nice one", cx));
        act(cx, &|window, cx| window.press("enter", cx));
        let (own, target) = (node.pubkey(), post.id.clone());
        let mine = move |node: &TestNode| {
            let (own, target) = (own.clone(), target.clone());
            node.run(move |state| async move {
                let feed = api::get_feed(&state, None, None, None).await?;
                Ok(feed
                    .into_iter()
                    .filter(|p| {
                        p.author == own
                            && (p.reply_to.as_ref() == Some(&target)
                                || p.quote_of.as_ref() == Some(&target))
                    })
                    .collect::<Vec<_>>())
            })
        };
        wait_until(cx, |_| mine(&node).len() == 1);
        let written = mine(&node).remove(0);
        assert_eq!(written.content, "Nice one");
        wait_until(cx, |cx| {
            shows(window, &format!("author-{}", written.id), cx)
        });
        assert!(composer(cx).is_none());
        let id = post.id.clone();
        wait_until(cx, |_| {
            let id = id.clone();
            peer.run(move |state| async move { api::get_post_counts(&state, id).await })
                .replies
                == 1
        });

        // A quote shows the quoted post below its text.
        open_menu(window, &post.id, cx);
        click(window, &quote, cx);
        cx.run_until_parked();
        assert!(matches!(composer(cx), Some(ComposeTarget::Quote { .. })));
        act(cx, &|window, cx| window.input("Look at this", cx));
        act(cx, &|window, cx| window.press("enter", cx));
        wait_until(cx, |_| mine(&node).len() == 2);
        let quoting = mine(&node)
            .into_iter()
            .find(|p| p.quote_of.is_some())
            .expect("the quote");
        assert_eq!(quoting.content, "Look at this");
        wait_until(cx, |cx| {
            shows(window, &format!("quoted-{}", quoting.id), cx)
        });

        // A quote without text is a repost, which shows the post reposted; the feed shows
        // that post itself, so the repost is on the profile.
        open_menu(window, &post.id, cx);
        click(window, &quote, cx);
        cx.run_until_parked();
        act(cx, &|window, cx| window.press("enter", cx));
        wait_until(cx, |_| mine(&node).len() == 3);
        let repost = mine(&node)
            .into_iter()
            .find(|p| p.quote_of.is_some() && p.content.is_empty())
            .expect("the repost");
        cx.update(|cx| open_profile(node.pubkey(), cx));
        wait_until(cx, |cx| shows(window, &format!("text-{}", repost.id), cx));
        assert!(!shows(window, &format!("quoted-{}", repost.id), cx));
    }

    #[gpui_kit::test]
    fn deleting_an_own_post_asks_first(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let post = node
            .run(|state| async move { api::create_post(&state, api::NewPost::text("Oops")).await });
        let (window, _app) = open(cx, node.take_events());
        let (author, delete) = (format!("author-{}", post.id), format!("delete-{}", post.id));
        wait_until(cx, |cx| shows(window, &format!("more-{}", post.id), cx));

        open_menu(window, &post.id, cx);
        click(window, &delete, cx);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(shows(window, &author, cx));

        open_menu(window, &post.id, cx);
        click(window, &delete, cx);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Delete");
        wait_until(cx, |cx| !shows(window, &author, cx));
        let id = post.id.clone();
        let stored = node.run(move |state| async move { api::get_post(&state, id).await });
        assert!(stored.is_none());
    }

    /// A tap on a post opens its thread. A tap on one of its actions does not, nor does a
    /// press that moves, as one selecting its text does.
    #[gpui_kit::test]
    fn a_tap_on_a_post_opens_its_thread(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let post =
            node.run(
                |state| async move { api::create_post(&state, api::NewPost::text("Hello")).await },
            );
        let (window, app) = open(cx, node.take_events());
        let opened = |cx: &mut TestAppContext| {
            app.read_with(cx, |app, cx| app.thread().map(|t| t.read(cx).id().clone()))
        };
        let (text, like) = (format!("text-{}", post.id), format!("like-{}", post.id));
        wait_until(cx, |cx| shows(window, &like, cx));

        click(window, &like, cx);
        open_menu(window, &post.id, cx);
        open_menu(window, &post.id, cx);
        assert_eq!(opened(cx), None);
        // A tap on the post while its menu is open only closes the menu.
        open_menu(window, &post.id, cx);
        assert!(shows(window, &format!("link-{}", post.id), cx));
        click(window, &text, cx);
        cx.run_until_parked();
        assert!(!shows(window, &format!("link-{}", post.id), cx));
        assert_eq!(opened(cx), None);

        let center = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window
                    .find(SharedString::from(text.clone()))
                    .bounds()
                    .center()
            })
            .expect("app window");
        cx.update_window(window, |_, window, cx| {
            window.drag(center, center + point(px(40.), px(0.)), cx)
        })
        .expect("app window");
        cx.run_until_parked();
        assert_eq!(opened(cx), None);

        click(window, &text, cx);
        cx.run_until_parked();
        assert_eq!(opened(cx), Some(post.id.clone()));

        // In its thread the post, with the replies heading under it, spans the list.
        wait_until(cx, |cx| shows(window, &format!("card-{}", post.id), cx));
        let (card, list) = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                (
                    window
                        .find(SharedString::from(format!("card-{}", post.id)))
                        .bounds(),
                    window.find("posts").bounds(),
                )
            })
            .expect("app window");
        assert!(
            card.size.width >= list.size.width - px(16.),
            "{card:?} in {list:?}"
        );
    }

    /// In a phone-width window, every action of an own post ends inside the card's
    /// padding, no two overlap, and each is tall enough for a finger.
    #[gpui_kit::test]
    fn a_narrow_window_shows_every_post_action(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let post = node
            .run(|state| async move { api::create_post(&state, api::NewPost::text("Mine")).await });
        let width = px(360.);
        let (window, _app) = open_sized(cx, node.take_events(), size(width, px(700.)));
        let ids = ["reply", "repost", "like", "bookmark", "more"]
            .map(|action| SharedString::from(format!("{action}-{}", post.id)));
        wait_until(cx, |cx| shows(window, &ids[4], cx));
        let bounds = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                ids.clone().map(|id| window.find(id).bounds())
            })
            .expect("app window");
        let right = width - bounds[0].left();
        for (id, bounds) in ids.iter().zip(bounds) {
            assert!(
                bounds.right() <= right,
                "{id}: {bounds:?}, right edge {right:?}"
            );
            assert!(bounds.size.height >= px(32.), "{id}: {bounds:?}");
        }
        for pair in bounds.windows(2) {
            assert!(!pair[0].intersects(&pair[1]), "{pair:?}");
        }
    }
}
