use crate::bridge::Node;
use crate::pictures::{self, Fit, Pictures};
#[cfg(not(target_os = "ios"))]
use crate::player::{Player, PlayerEvent};
use crate::translate::tr;
use crate::util::auto_loaded_pictures;
use crate::util::probe_image;
use gpui_kit::{AppContext, ClipboardItem, Context, Entity, ImageSource, SharedString, Size, Task};
#[cfg(not(target_os = "ios"))]
use gpui_kit::{Subscription, Window};
use node::api;
use node::types::PostCounts;
use protocol::{Id, MediaAttachment, Post, Profile, Pubkey, short_id};
#[cfg(not(target_os = "ios"))]
use std::collections::{HashMap, HashSet};
#[cfg(not(target_os = "ios"))]
use std::path::PathBuf;
use std::time::Duration;

/// The start of the name of the directory played files are written to.
#[cfg(not(target_os = "ios"))]
const MEDIA_DIR_PREFIX: &str = "proscenium-media-";

/// The state of an image blob.
pub enum Media {
    Loading,
    /// The blob is stored and holds a picture of this size in pixels as drawn.
    Ready(Size<u32>),
    Failed(SharedString),
}

/// What the user and others did with a post.
pub struct Engagement {
    pub counts: PostCounts,
    pub bookmarked: bool,
    /// The post's author deleted it, and it is kept on this device by the user's choice.
    pub deleted: bool,
    /// The last action of the user on the post failed.
    pub error: Option<SharedString>,
}

/// Where the copying of a post's link stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkCopy {
    /// The discovery servers are being asked whether one shows the post.
    Looking,
    /// The address of the post's page on a discovery server was copied.
    Web,
    /// No server shows the post: the `proscenium://` link, which opens in the app, was
    /// copied.
    App,
}

/// Time "copied" is shown after a link was copied.
const LINK_COPIED_SHOWN: Duration = Duration::from_secs(2);
/// The most bytes an avatar may have. It loads without a click, so it is fetched as an
/// automatic download, within this size and the shorter time limit of those, and does not
/// take the slots of the downloads the user asks for. The app fits the avatars it adds
/// to 512 pixels.
const AVATAR_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Players kept open: the one in use and the one used before it (`player_used`).
#[cfg(not(target_os = "ios"))]
const PLAYERS_KEPT: usize = 2;
/// Least time between two retries of the profiles that were not stored and the avatars
/// that failed to load (`reload_missing`).
const RETRY_INTERVAL: Duration = Duration::from_secs(120);

/// An action of the user on a post.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PostAction {
    Like,
    Repost,
    Bookmark,
}

/// Profiles, pictures and post engagement shared by every view. Views observe the
/// cache and redraw when a load finishes.
pub struct Cache {
    profiles: HashMap<Pubkey, Profile>,
    requested_profiles: HashSet<Pubkey>,
    /// When the missing profiles and the avatars that failed to load were last loaded
    /// again.
    retried: Option<std::time::Instant>,
    /// Whether the posts that were not stored are being looked up again.
    rechecking_posts: bool,
    /// Profiles asked for by rows being drawn (`want_profiles`), loaded together once the
    /// frame is drawn.
    wanted_profiles: Vec<Pubkey>,
    /// The blocked users among the profiles loaded: their avatars are neither loaded nor
    /// shown, so that one deleted with their content (`api::delete_blocked_user_content`)
    /// is not downloaded again.
    blocked: HashSet<Pubkey>,
    /// Keyed by blob ticket.
    media: HashMap<String, Media>,
    /// The pictures the user's setting keeps from loading without a click
    /// (`load_pictures`), by blob ticket: who attached each and the most bytes it may have.
    held: HashMap<String, (Pubkey, u64)>,
    pictures: Entity<Pictures>,
    _not_stored: Subscription,
    /// Keyed by post id.
    engagement: HashMap<Id, Engagement>,
    /// Posts with an action of the user in progress.
    acting: HashSet<Id>,
    /// The post whose link is being copied or was copied a moment ago.
    link_copy: Option<(Id, LinkCopy)>,
    _link_copy: Option<Task<()>>,
    /// Posts whose engagement may have changed since it was loaded: loaded again once
    /// shown (`load_stale_engagement`).
    stale: HashSet<Id>,
    /// Pubkeys offered for mentions in every composer: follows and followers.
    mention_users: Vec<Pubkey>,
    /// Whether posts and users can be reported (`reload_reporting`).
    reporting: bool,
    /// Quoted, reposted and replied-to posts by id.
    posts: HashMap<Id, Stored>,
    /// Video and audio players by blob ticket.
    #[cfg(not(target_os = "ios"))]
    players: HashMap<String, (Entity<Player>, Subscription)>,
    /// The tickets of the players, the one started or played last at the end.
    #[cfg(not(target_os = "ios"))]
    players_used: Vec<String>,
    /// The directory played files are written to, removed when the app quits.
    #[cfg(not(target_os = "ios"))]
    media_dir: Option<(tempfile::TempDir, Subscription)>,
    /// Files written so far, which numbers them.
    #[cfg(not(target_os = "ios"))]
    media_files: u64,
}

/// A post looked up in storage.
enum Stored {
    Loading,
    Missing,
    Found(Box<Post>),
}

impl Cache {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let pictures = cx.new(Pictures::new);
        // A picture removed from the device since it loaded waits for Redownload.
        let not_stored = cx.subscribe(&pictures, |cache, _, pictures::NotStored(ticket), cx| {
            cache.media.insert(
                ticket.to_string(),
                Media::Failed(tr!("No longer stored on this device")),
            );
            cx.notify();
        });
        Self {
            profiles: HashMap::new(),
            requested_profiles: HashSet::new(),
            retried: None,
            rechecking_posts: false,
            wanted_profiles: Vec::new(),
            blocked: HashSet::new(),
            media: HashMap::new(),
            held: HashMap::new(),
            pictures,
            _not_stored: not_stored,
            engagement: HashMap::new(),
            acting: HashSet::new(),
            link_copy: None,
            _link_copy: None,
            stale: HashSet::new(),
            mention_users: Vec::new(),
            reporting: false,
            posts: HashMap::new(),
            #[cfg(not(target_os = "ios"))]
            players: HashMap::new(),
            #[cfg(not(target_os = "ios"))]
            players_used: Vec::new(),
            #[cfg(not(target_os = "ios"))]
            media_dir: None,
            #[cfg(not(target_os = "ios"))]
            media_files: 0,
        }
    }

    /// The display name of `pubkey`, or its short id while the profile is unknown or has
    /// no name.
    pub fn display_name(&self, pubkey: &Pubkey) -> SharedString {
        match self.profiles.get(pubkey) {
            Some(profile) if !profile.display_name.trim().is_empty() => {
                profile.display_name.clone().into()
            }
            _ => short_id(pubkey).to_string().into(),
        }
    }

    pub fn profile(&self, pubkey: &Pubkey) -> Option<&Profile> {
        self.profiles.get(pubkey)
    }

    /// The avatar of `pubkey` once it is loaded; none for a blocked user, who is shown
    /// with initials.
    pub fn avatar(&self, pubkey: &Pubkey) -> Option<ImageSource> {
        if self.blocked.contains(pubkey) {
            return None;
        }
        let ticket = self.profiles.get(pubkey)?.avatar_ticket.as_ref()?;
        self.picture(ticket, Fit::Avatar)
    }

    /// The picture in the image blob `ticket`, drawn for `fit`, once the blob is stored.
    pub fn picture(&self, ticket: &str, fit: Fit) -> Option<ImageSource> {
        match self.media.get(ticket)? {
            Media::Ready(natural) => Some(pictures::source(
                self.pictures.downgrade(),
                ticket.to_string().into(),
                *natural,
                fit,
            )),
            _ => None,
        }
    }

    pub fn media(&self, ticket: &str) -> Option<&Media> {
        self.media.get(ticket)
    }

    /// The player of the video or audio `ticket`, once the user started it.
    #[cfg(not(target_os = "ios"))]
    pub fn player(&self, ticket: &str) -> Option<&Entity<Player>> {
        self.players.get(ticket).map(|(player, _)| player)
    }

    /// Fetch and play the video or audio `attachment`. Only one plays at a time.
    #[cfg(not(target_os = "ios"))]
    pub fn play_media(
        &mut self,
        attachment: MediaAttachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_player(attachment, false, window, cx);
    }

    /// Download the video or audio `attachment` again from its provider, without the local
    /// copy, and play it in place of its player.
    #[cfg(not(target_os = "ios"))]
    pub fn redownload_media(
        &mut self,
        attachment: MediaAttachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_player(&attachment.ticket, cx);
        self.start_player(attachment, true, window, cx);
    }

    /// Drop the player of `ticket` and remove its file.
    #[cfg(not(target_os = "ios"))]
    fn close_player(&mut self, ticket: &str, cx: &mut Context<Self>) {
        self.players_used.retain(|used| used != ticket);
        if let Some((player, _)) = self.players.remove(ticket)
            && let Some(path) = player.read(cx).path()
            && let Err(e) = std::fs::remove_file(path)
        {
            log::debug!("removing {}: {e}", path.display());
        }
    }

    /// The player of `ticket` was started or played: it is used last. Beyond the last
    /// `PLAYERS_KEPT` used, players close, as each holds a copy of its file, a decoder
    /// and its timers; one played again is opened again.
    #[cfg(not(target_os = "ios"))]
    fn player_used(&mut self, ticket: &str, cx: &mut Context<Self>) {
        self.players_used.retain(|used| used != ticket);
        self.players_used.push(ticket.to_string());
        let unused = self.players_used.len().saturating_sub(PLAYERS_KEPT);
        let old: Vec<String> = self.players_used.drain(..unused).collect();
        for ticket in old {
            self.close_player(&ticket, cx);
        }
    }

    #[cfg(not(target_os = "ios"))]
    fn start_player(
        &mut self,
        attachment: MediaAttachment,
        redownload: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.media_path(cx);
        let ticket = attachment.ticket.clone();
        let player = cx.new(|cx| Player::new(attachment, path, redownload, window, cx));
        let events = cx.subscribe(&player, |cache, player, event, cx| match event {
            PlayerEvent::Playing => {
                for (other, _) in cache.players.values() {
                    if *other != player {
                        other.update(cx, |other, cx| other.pause(cx));
                    }
                }
                if let Some(ticket) = cache.ticket_of(&player) {
                    cache.player_used(&ticket, cx);
                }
                cx.notify();
            }
            PlayerEvent::Closed => {
                if let Some(ticket) = cache.ticket_of(&player) {
                    cache.close_player(&ticket, cx);
                }
                cx.notify();
            }
        });
        self.players.insert(ticket.clone(), (player, events));
        self.player_used(&ticket, cx);
        cx.notify();
    }

    #[cfg(not(target_os = "ios"))]
    fn ticket_of(&self, player: &Entity<Player>) -> Option<String> {
        self.players
            .iter()
            .find(|(_, (open, _))| open == player)
            .map(|(ticket, _)| ticket.clone())
    }

    /// Pause every player, as when the page they are on is left.
    #[cfg(not(target_os = "ios"))]
    pub fn pause_players(&mut self, cx: &mut Context<Self>) {
        for (player, _) in self.players.values() {
            player.update(cx, |player, cx| player.pause(cx));
        }
    }

    /// A new file for a played attachment, in a temporary directory created on first use.
    /// The name is not taken from the attachment, which comes from other users.
    #[cfg(not(target_os = "ios"))]
    fn media_path(&mut self, cx: &mut Context<Self>) -> Result<PathBuf, String> {
        if self.media_dir.is_none() {
            #[cfg(target_os = "android")]
            remove_media_dirs();
            let dir = tempfile::Builder::new()
                .prefix(MEDIA_DIR_PREFIX)
                .tempdir()
                .map_err(|e| {
                    tr!("Cannot create a directory to play from: {error}", error = e).to_string()
                })?;
            let on_quit = cx.on_app_quit(|cache, _| {
                cache.players.clear();
                cache.players_used.clear();
                cache.media_dir = None;
                async {}
            });
            self.media_dir = Some((dir, on_quit));
        }
        let (dir, _) = self.media_dir.as_ref().expect("created above");
        self.media_files += 1;
        Ok(dir.path().join(format!("media-{}", self.media_files)))
    }

    /// A quoted, reposted or replied-to post, once loaded from storage.
    pub fn post(&self, id: &Id) -> Option<&Post> {
        match self.posts.get(id)? {
            Stored::Found(post) => Some(post),
            Stored::Loading | Stored::Missing => None,
        }
    }

    /// The post `id` left storage: quotes and replies show it as missing from now on.
    pub fn post_deleted(&mut self, id: &Id, cx: &mut Context<Self>) {
        if let Some(stored) = self.posts.get_mut(id)
            && !matches!(stored, Stored::Missing)
        {
            *stored = Stored::Missing;
            cx.notify();
        }
    }

    /// Whether the post `id` was looked up and is not stored.
    pub fn is_missing(&self, id: &Id) -> bool {
        matches!(self.posts.get(id), Some(Stored::Missing))
    }

    /// Look up again the posts that were not stored, as they may have arrived since, one
    /// lookup at a time, still shown as missing meanwhile. At most once in
    /// `RETRY_INTERVAL`, also look up again the profiles that were not stored and load
    /// again the avatars that failed to load: their users may be online now.
    pub fn reload_missing(&mut self, cx: &mut Context<Self>) {
        if self.retried.is_none_or(|at| at.elapsed() >= RETRY_INTERVAL) {
            self.retried = Some(std::time::Instant::now());
            let missing: Vec<Pubkey> = self
                .requested_profiles
                .iter()
                .filter(|pubkey| !self.profiles.contains_key(*pubkey))
                .cloned()
                .collect();
            for pubkey in &missing {
                self.requested_profiles.remove(pubkey);
            }
            self.load_profiles(missing, cx);
            let failed: Vec<String> = self
                .profiles
                .iter()
                .filter(|(pubkey, _)| !self.blocked.contains(*pubkey))
                .filter_map(|(_, profile)| profile.avatar_ticket.clone())
                .filter(|ticket| matches!(self.media.get(ticket), Some(Media::Failed(_))))
                .collect();
            for ticket in failed {
                self.load_image(ticket, Some(AVATAR_MAX_BYTES), cx);
            }
        }
        if self.rechecking_posts {
            return;
        }
        let missing: Vec<Id> = self
            .posts
            .iter()
            .filter(|(_, stored)| matches!(stored, Stored::Missing))
            .map(|(id, _)| id.clone())
            .collect();
        if !missing.is_empty() {
            self.rechecking_posts = true;
            self.look_up_posts(missing, cx);
        }
    }

    /// Load the stored posts `ids` that were not requested before, with their authors'
    /// profiles, their automatically fetched images and their counts.
    pub fn load_posts(&mut self, ids: impl IntoIterator<Item = Id>, cx: &mut Context<Self>) {
        let missing: Vec<Id> = ids
            .into_iter()
            .filter(|id| !self.posts.contains_key(id))
            .collect();
        if missing.is_empty() {
            return;
        }
        for id in &missing {
            self.posts.insert(id.clone(), Stored::Loading);
        }
        self.look_up_posts(missing, cx);
    }

    /// Look up the posts `missing` in storage: found ones are loaded with their authors'
    /// profiles, automatically fetched images and counts, and the rest are missing.
    fn look_up_posts(&mut self, missing: Vec<Id>, cx: &mut Context<Self>) {
        let requested = missing.clone();
        let lookup = Node::global(cx).call(move |state| async move {
            let mut found = Vec::new();
            for id in missing {
                match api::get_post(&state, id.clone()).await {
                    Ok(Some(post)) => found.push(post),
                    Ok(None) => {}
                    Err(e) => log::warn!("loading post {id}: {e}"),
                }
            }
            Ok(found)
        });
        cx.spawn(async move |this, cx| {
            let found = lookup.await.unwrap_or_else(|e| {
                log::warn!("loading posts: {e}");
                Vec::new()
            });
            let _ = this.update(cx, |this, cx| {
                this.load_profiles(found.iter().map(|p| p.author.clone()), cx);
                this.load_engagement(found.iter().map(|p| p.id.clone()), cx);
                let pictures = found.iter().flat_map(|post| {
                    auto_loaded_pictures(&post.media)
                        .map(|(ticket, max_size)| (post.author.clone(), ticket, max_size))
                });
                this.load_pictures(pictures.collect(), cx);
                for post in found {
                    this.posts
                        .insert(post.id.clone(), Stored::Found(Box::new(post)));
                }
                for id in requested {
                    if let Some(stored @ Stored::Loading) = this.posts.get_mut(&id) {
                        *stored = Stored::Missing;
                    }
                }
                this.rechecking_posts = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether Report is offered on posts and users: in the builds for Android and iOS,
    /// whose stores ask for it (`report::ON_THIS_PLATFORM`). A report goes to a discovery
    /// server, so it is not offered while the user's own profile is Private and no server
    /// is added: that user has kept away from servers.
    pub fn can_report(&self) -> bool {
        crate::report::ON_THIS_PLATFORM && self.reporting
    }

    /// Work out `can_report` again, after the own profile or the server list changed.
    pub fn reload_reporting(&mut self, cx: &mut Context<Self>) {
        let read = Node::global(cx).call(|state| async move {
            let Some(profile) = api::get_my_profile(&state).await? else {
                return Ok(false);
            };
            let servers = api::list_servers(&state).await?;
            Ok(profile.visibility != protocol::Visibility::Private || !servers.is_empty())
        });
        cx.spawn(async move |this, cx| {
            let reporting = match read.await {
                Ok(reporting) => reporting,
                Err(e) => {
                    log::warn!("reading whether reports are offered: {e}");
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this.reporting != reporting {
                    this.reporting = reporting;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn mention_users(&self) -> &[Pubkey] {
        &self.mention_users
    }

    /// Set the users offered for mentions, in the order they are listed.
    pub fn set_mention_users(&mut self, users: Vec<Pubkey>, cx: &mut Context<Self>) {
        self.mention_users = users;
        cx.notify();
    }

    pub fn engagement(&self, post_id: &Id) -> Option<&Engagement> {
        self.engagement.get(post_id)
    }

    pub fn is_acting(&self, post_id: &Id) -> bool {
        self.acting.contains(post_id)
    }

    /// Where the copying of the link to `post_id` stands, if it was asked for a moment
    /// ago.
    pub fn link_copy(&self, post_id: &Id) -> Option<LinkCopy> {
        self.link_copy
            .as_ref()
            .filter(|(id, _)| id == post_id)
            .map(|(_, state)| *state)
    }

    /// Copy a link to the post `post_id` of `author`: the address of its page on a
    /// discovery server that shows it (`api::web_link_to_post`), which anyone can open,
    /// or else the `proscenium://` link, which the app opens.
    pub fn copy_link(&mut self, post_id: &Id, author: &Pubkey, cx: &mut Context<Self>) {
        if matches!(self.link_copy, Some((_, LinkCopy::Looking))) {
            return;
        }
        self.link_copy = Some((post_id.clone(), LinkCopy::Looking));
        let app_link = protocol::links::post_link(author, post_id);
        let (id, author) = (post_id.clone(), author.clone());
        let lookup = Node::global(cx)
            .call(move |state| async move { api::web_link_to_post(&state, author, id).await });
        let id = post_id.clone();
        self._link_copy = Some(cx.spawn(async move |this, cx| {
            let web = lookup.await.unwrap_or_else(|e| {
                log::warn!("looking for a post's page: {e}");
                None
            });
            let _ = this.update(cx, |this, cx| {
                let state = if web.is_some() {
                    LinkCopy::Web
                } else {
                    LinkCopy::App
                };
                cx.write_to_clipboard(ClipboardItem::new_string(web.unwrap_or(app_link)));
                this.link_copy = Some((id, state));
                cx.notify();
            });
            cx.background_executor().timer(LINK_COPIED_SHOWN).await;
            let _ = this.update(cx, |this, cx| {
                this.link_copy = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Load the counts, the bookmark state and the deletion state of the posts `ids` from
    /// storage.
    pub fn load_engagement(&mut self, ids: impl IntoIterator<Item = Id>, cx: &mut Context<Self>) {
        let mut ids: Vec<Id> = ids.into_iter().collect();
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            return;
        }
        for id in &ids {
            self.stale.remove(id);
        }
        let failed = ids.clone();
        let lookup = Node::global(cx).call(move |state| async move {
            let mut found = Vec::with_capacity(ids.len());
            for chunk in ids.chunks(api::MAX_ENGAGEMENT_IDS) {
                found.extend(api::get_engagement(&state, chunk.to_vec()).await?);
            }
            Ok(found)
        });
        cx.spawn(async move |this, cx| match lookup.await {
            Ok(found) => {
                let _ = this.update(cx, |this, cx| {
                    for found in found {
                        let error = this.engagement.remove(&found.id).and_then(|e| e.error);
                        this.engagement.insert(
                            found.id,
                            Engagement {
                                counts: found.counts,
                                bookmarked: found.bookmarked,
                                deleted: found.deleted,
                                error,
                            },
                        );
                    }
                    cx.notify();
                });
            }
            Err(e) => {
                log::warn!("loading post counts: {e}");
                // Loaded again once shown.
                let _ = this.update(cx, |this, _| this.stale.extend(failed));
            }
        })
        .detach();
    }

    /// After an event that may have changed the engagement of any post: load that of the
    /// shown posts `shown` again, and that of every other post loaded before once it is
    /// shown (`load_stale_engagement`).
    pub fn reload_engagement(&mut self, shown: Vec<Id>, cx: &mut Context<Self>) {
        // Those whose load failed stay stale too.
        self.stale.extend(self.engagement.keys().cloned());
        self.load_stale_engagement(shown, cx);
    }

    /// Load the engagement of those of the shown posts `shown` that may have changed
    /// since it was loaded.
    pub fn load_stale_engagement(&mut self, shown: Vec<Id>, cx: &mut Context<Self>) {
        let stale: Vec<Id> = shown
            .into_iter()
            .filter(|id| self.stale.contains(id))
            .collect();
        self.load_engagement(stale, cx);
    }

    /// Show `error` under the post `post_id`.
    pub fn set_error(&mut self, post_id: &Id, error: SharedString, cx: &mut Context<Self>) {
        if let Some(engagement) = self.engagement.get_mut(post_id) {
            engagement.error = Some(error);
            cx.notify();
        }
    }

    /// Like or unlike, repost or undo the repost of, or bookmark or unbookmark the post
    /// `post_id` by `author`, depending on its current state, then load its counts again.
    pub fn act(
        &mut self,
        post_id: &Id,
        author: &Pubkey,
        action: PostAction,
        cx: &mut Context<Self>,
    ) {
        let Some(engagement) = self.engagement.get_mut(post_id) else {
            return;
        };
        if !self.acting.insert(post_id.clone()) {
            return;
        }
        engagement.error = None;
        let (id, author) = (post_id.clone(), author.clone());
        let undo = match action {
            PostAction::Like => engagement.counts.liked_by_me,
            PostAction::Repost => engagement.counts.reposted_by_me,
            PostAction::Bookmark => engagement.bookmarked,
        };
        let run = Node::global(cx).call(move |state| async move {
            match (action, undo) {
                (PostAction::Like, false) => api::like_post(&state, id, author).await.map(drop),
                (PostAction::Like, true) => api::unlike_post(&state, id).await,
                (PostAction::Repost, false) => api::repost(&state, id, author).await.map(drop),
                (PostAction::Repost, true) => api::unrepost(&state, id).await,
                (PostAction::Bookmark, _) => api::toggle_bookmark(&state, id).await.map(drop),
            }
        });
        let id = post_id.clone();
        cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, |this, cx| {
                this.acting.remove(&id);
                match result {
                    Ok(()) if action == PostAction::Repost => {
                        crate::app::reposts_changed(id.clone(), !undo, cx);
                    }
                    Ok(()) => {}
                    Err(e) => {
                        let error = match (action, undo) {
                            (PostAction::Like, false) => tr!("Like failed: {error}", error = e),
                            (PostAction::Like, true) => tr!("Unlike failed: {error}", error = e),
                            (PostAction::Repost, false) => tr!("Repost failed: {error}", error = e),
                            (PostAction::Repost, true) => {
                                tr!("Undoing the repost failed: {error}", error = e)
                            }
                            (PostAction::Bookmark, _) => tr!("Bookmark failed: {error}", error = e),
                        };
                        if let Some(engagement) = this.engagement.get_mut(&id) {
                            engagement.error = Some(error);
                        }
                    }
                }
                this.load_engagement([id], cx);
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(test)]
    pub fn insert_media(&mut self, ticket: String, media: Media) {
        self.media.insert(ticket, media);
    }

    /// Load the profiles of `pubkeys` not asked for yet, together with those the other
    /// rows drawn in the same frame ask for: for long lists whose rows are drawn only
    /// when shown.
    pub fn want_profiles(
        &mut self,
        pubkeys: impl IntoIterator<Item = Pubkey>,
        cx: &mut Context<Self>,
    ) {
        let first = self.wanted_profiles.is_empty();
        self.wanted_profiles.extend(
            pubkeys
                .into_iter()
                .filter(|pubkey| !self.requested_profiles.contains(pubkey)),
        );
        if first && !self.wanted_profiles.is_empty() {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |this, cx| {
                    let wanted = std::mem::take(&mut this.wanted_profiles);
                    this.load_profiles(wanted, cx);
                });
            })
            .detach();
        }
    }

    /// Load the stored profiles of `pubkeys` that were not requested before, and their
    /// avatars, except those of blocked users. Those that fail to load are asked for again
    /// when next wanted.
    pub fn load_profiles(
        &mut self,
        pubkeys: impl IntoIterator<Item = Pubkey>,
        cx: &mut Context<Self>,
    ) {
        let missing: Vec<Pubkey> = pubkeys
            .into_iter()
            .filter(|pubkey| self.requested_profiles.insert(pubkey.clone()))
            .collect();
        if missing.is_empty() {
            return;
        }
        let asked = missing.clone();
        let lookup = Node::global(cx).call(move |state| async move {
            let mut found = Vec::with_capacity(missing.len());
            for chunk in missing.chunks(api::MAX_PROFILE_IDS) {
                found.extend(api::get_profiles(&state, chunk.to_vec()).await?);
            }
            Ok(found)
        });
        cx.spawn(async move |this, cx| {
            let found = match lookup.await {
                Ok(found) => found,
                Err(e) => {
                    log::warn!("loading profiles: {e}");
                    // They are asked for again when next wanted.
                    let _ = this.update(cx, |this, _| {
                        for pubkey in &asked {
                            this.requested_profiles.remove(pubkey);
                        }
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                for api::UserProfile {
                    pubkey,
                    profile,
                    blocked,
                } in found
                {
                    let changed = if blocked {
                        this.blocked.insert(pubkey.clone())
                    } else {
                        this.blocked.remove(&pubkey)
                    };
                    match profile {
                        Some(profile) => this.insert_profile(pubkey, profile, cx),
                        None if changed => cx.notify(),
                        None => {}
                    }
                }
            });
        })
        .detach();
    }

    /// Store the profile of `pubkey` and start loading its avatar, unless the user is
    /// blocked.
    pub fn insert_profile(&mut self, pubkey: Pubkey, profile: Profile, cx: &mut Context<Self>) {
        if let Some(ticket) = &profile.avatar_ticket
            && !self.blocked.contains(&pubkey)
        {
            self.load_image(ticket.clone(), Some(AVATAR_MAX_BYTES), cx);
        }
        // The list of accounts shows the own profile's name while another account runs.
        crate::accounts::describe_active(&pubkey, &profile.display_name, cx);
        self.requested_profiles.insert(pubkey.clone());
        self.profiles.insert(pubkey, profile);
        cx.notify();
    }

    /// Load the profile of `pubkey` again, after it changed or the user was blocked or
    /// unblocked.
    /// Drop the profile of `pubkey`, as if it had not loaded yet.
    #[cfg(test)]
    pub fn forget_profile(&mut self, pubkey: &Pubkey) {
        self.profiles.remove(pubkey);
        self.requested_profiles.remove(pubkey);
    }

    pub fn reload_profile(&mut self, pubkey: Pubkey, cx: &mut Context<Self>) {
        if pubkey == *Node::global(cx).pubkey() {
            // The own profile's visibility decides with the servers whether Report shows.
            self.reload_reporting(cx);
        }
        self.requested_profiles.remove(&pubkey);
        self.load_profiles([pubkey], cx);
    }

    /// Whether the user's setting keeps the picture `ticket` from loading without a click.
    pub fn is_held(&self, ticket: &str) -> bool {
        self.held.contains_key(ticket)
    }

    /// Load `pictures`, which load without the user asking (`auto_loaded_pictures`): for
    /// each, who attached it, its blob's ticket and the most bytes it may have. The node
    /// says which of them the user's setting lets load (`api::media_auto_loaded`); the
    /// others are held until the user asks for them.
    pub fn load_pictures(&mut self, pictures: Vec<(Pubkey, String, u64)>, cx: &mut Context<Self>) {
        let pictures: Vec<_> = pictures
            .into_iter()
            .filter(|(_, ticket, _)| {
                !matches!(
                    self.media.get(ticket),
                    Some(Media::Loading | Media::Ready(..))
                )
            })
            .collect();
        if pictures.is_empty() {
            return;
        }
        let asked: Vec<_> = pictures
            .iter()
            .map(|(author, ticket, _)| (author.clone(), ticket.clone()))
            .collect();
        let decide = Node::global(cx)
            .call(move |state| async move { api::media_auto_loaded(&state, asked).await });
        cx.spawn(async move |this, cx| {
            let loaded = match decide.await {
                Ok(loaded) => loaded,
                Err(e) => {
                    log::warn!("reading whether pictures load by themselves: {e}");
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                for ((author, ticket, max_size), load) in pictures.into_iter().zip(loaded) {
                    if load {
                        this.held.remove(&ticket);
                        this.load_image(ticket, Some(max_size), cx);
                    } else {
                        this.held.insert(ticket, (author, max_size));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask again for the pictures held, after the user changed the setting.
    pub fn load_held_pictures(&mut self, cx: &mut Context<Self>) {
        let held = std::mem::take(&mut self.held);
        let pictures = held
            .into_iter()
            .map(|(ticket, (author, max_size))| (author, ticket, max_size));
        self.load_pictures(pictures.collect(), cx);
    }

    /// Fetch the image blob named by `ticket` into the blob store and read the size of its
    /// picture, unless it is loaded or loading. `max_size` is passed to
    /// `api::fetch_blob_bytes`: `None` for a download the user asked for.
    pub fn load_image(&mut self, ticket: String, max_size: Option<u64>, cx: &mut Context<Self>) {
        if matches!(
            self.media.get(&ticket),
            Some(Media::Loading | Media::Ready(..))
        ) {
            return;
        }
        self.held.remove(&ticket);
        self.media.insert(ticket.clone(), Media::Loading);
        let fetch_ticket = ticket.clone();
        let fetch = Node::global(cx).call(move |state| async move {
            api::fetch_blob_bytes(&state, fetch_ticket, max_size).await
        });
        cx.spawn(async move |this, cx| {
            let media = match fetch.await {
                Ok(bytes) => match probe_image(&bytes) {
                    Some((_, size)) => Media::Ready(size),
                    None => Media::Failed(tr!("unsupported image format")),
                },
                Err(e) => Media::Failed(e.to_string().into()),
            };
            let _ = this.update(cx, |this, cx| {
                if let Media::Ready(_) = media {
                    // A decode that failed while it was not stored is tried again.
                    this.pictures
                        .update(cx, |pictures, _| pictures.forget(&ticket));
                }
                this.media.insert(ticket, media);
                cx.notify();
            });
        })
        .detach();
    }

    /// Download the image blob named by `ticket` again from the node in the ticket,
    /// without the local copy, and show the downloaded picture from now on.
    pub fn redownload_image(&mut self, ticket: String, cx: &mut Context<Self>) {
        if matches!(self.media.get(&ticket), Some(Media::Loading)) {
            return;
        }
        self.media.insert(ticket.clone(), Media::Loading);
        cx.notify();
        let fetch_ticket = ticket.clone();
        let fetch = Node::global(cx)
            .call(move |state| async move { api::refetch_blob_bytes(&state, fetch_ticket).await });
        cx.spawn(async move |this, cx| {
            let fetched = fetch.await;
            let _ = this.update(cx, |this, cx| {
                let media = match fetched {
                    Ok(bytes) => match probe_image(&bytes) {
                        Some((_, size)) => {
                            this.pictures
                                .update(cx, |pictures, _| pictures.replace(&ticket, bytes));
                            Media::Ready(size)
                        }
                        None => Media::Failed(tr!("unsupported image format")),
                    },
                    Err(e) => Media::Failed(e.to_string().into()),
                };
                this.media.insert(ticket, media);
                cx.notify();
            });
        })
        .detach();
    }
}

/// Remove the directories played files were written to by earlier runs. Android stops
/// the app without letting it quit, so they stay behind; its temporary directory is the
/// app's own cache directory, which no other process uses.
#[cfg(target_os = "android")]
fn remove_media_dirs() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(MEDIA_DIR_PREFIX)
            && let Err(e) = std::fs::remove_dir_all(entry.path())
        {
            log::warn!("removing {} failed: {e}", entry.path().display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::{AppContext, TestAppContext};
    use protocol::test_util::*;

    /// Pictures of others load by themselves as the setting allows: always, from the users
    /// the user follows, or never. The user's own, and those the device holds, always do,
    /// and a held one loads when asked for.
    #[gpui_kit::test]
    fn pictures_load_by_themselves_as_the_setting_allows(cx: &mut TestAppContext) {
        use crate::util::AUTO_FETCH_MAX_BYTES;
        use node::api::MediaAutoLoad;

        let node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        node.introduce(&peer);
        let dir = tempfile::tempdir().unwrap();
        // The ticket of a picture of one shade that `node` holds.
        let picture = |node: &TestNode, shade: u8| {
            let path = dir.path().join(format!("{shade}.png"));
            let mut png = Vec::new();
            let mut encoder = png::Encoder::new(&mut png, 3, 2);
            encoder.set_color(png::ColorType::Rgb);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[shade; 18]).unwrap();
            drop(writer);
            std::fs::write(&path, png).unwrap();
            node.run(move |state| async move { api::add_blob_from_file(&state, &path).await })
                .ticket
        };
        let (first, second, own) = (picture(&peer, 1), picture(&peer, 2), picture(&node, 3));
        let (bea, tess) = (peer.pubkey(), node.pubkey());
        let choose = |choice: MediaAutoLoad| {
            node.run(move |state| async move { api::set_media_auto_load(&state, choice).await })
        };
        let ask =
            |cx: &mut TestAppContext, cache: &Entity<Cache>, author: &Pubkey, ticket: &str| {
                let picture = (author.clone(), ticket.to_string(), AUTO_FETCH_MAX_BYTES);
                cache.update(cx, |cache, cx| cache.load_pictures(vec![picture], cx));
            };
        let ready = |cx: &mut TestAppContext, cache: &Entity<Cache>, ticket: &str| {
            cache.read_with(cx, |c, _| matches!(c.media(ticket), Some(Media::Ready(_))))
        };
        let held = |cx: &mut TestAppContext, cache: &Entity<Cache>, ticket: &str| {
            cache.read_with(cx, |c, _| c.is_held(ticket) && c.media(ticket).is_none())
        };

        // Never: another user's picture waits, the user's own shows.
        choose(MediaAutoLoad::Never);
        let cache = cx.new(Cache::new);
        ask(cx, &cache, &bea, &first);
        ask(cx, &cache, &tess, &own);
        wait_until(cx, |cx| held(cx, &cache, &first) && ready(cx, &cache, &own));

        // From people I follow: it waits until the user follows its author.
        choose(MediaAutoLoad::Follows);
        cache.update(cx, |cache, cx| cache.load_held_pictures(cx));
        wait_until(cx, |cx| held(cx, &cache, &first));
        let (node_id, pubkey) = (peer.node_id(), bea.clone());
        node.run(move |state| async move { api::follow_user(&state, node_id, Some(pubkey)).await });
        cache.update(cx, |cache, cx| cache.load_held_pictures(cx));
        wait_until(cx, |cx| ready(cx, &cache, &first));

        // Never again: the picture the device now holds shows, another one waits, and
        // loads when the user asks for it.
        choose(MediaAutoLoad::Never);
        let fresh = cx.new(Cache::new);
        ask(cx, &fresh, &bea, &first);
        ask(cx, &fresh, &bea, &second);
        wait_until(cx, |cx| {
            ready(cx, &fresh, &first) && held(cx, &fresh, &second)
        });
        let ticket = second.clone();
        fresh.update(cx, |cache, cx| cache.load_image(ticket, None, cx));
        wait_until(cx, |cx| ready(cx, &fresh, &second));
        assert!(!fresh.read_with(cx, |cache, _| cache.is_held(&second)));

        // Always: nothing waits.
        choose(MediaAutoLoad::Always);
        let third = picture(&peer, 4);
        ask(cx, &fresh, &bea, &third);
        wait_until(cx, |cx| ready(cx, &fresh, &third));
    }

    #[gpui_kit::test]
    fn a_post_not_stored_is_missing_until_it_arrives(cx: &mut TestAppContext) {
        let node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.set_profile("Tess");
        peer.set_profile("Bea");
        let own = node
            .run(|state| async move { api::create_post(&state, api::NewPost::text("Mine")).await });
        let theirs = peer.run(|state| async move {
            api::create_post(&state, api::NewPost::text("Theirs")).await
        });
        let cache = cx.new(Cache::new);
        let (own, theirs) = (own.id, theirs.id);
        cache.update(cx, |cache, cx| {
            cache.load_posts([own.clone(), theirs.clone(), id("unknown")], cx)
        });
        wait_until(cx, |cx| cache.read_with(cx, |c, _| c.is_missing(&theirs)));
        cache.read_with(cx, |cache, _| {
            assert_eq!(cache.post(&own).map(|p| p.content.as_str()), Some("Mine"));
            assert!(cache.is_missing(&id("unknown")));
        });

        node.befriend(&peer);
        let bea = peer.pubkey();
        node.run(move |state| async move { api::sync_posts(&state, bea).await });
        cache.update(cx, |cache, cx| cache.reload_missing(cx));
        wait_until(cx, |cx| {
            cache.read_with(cx, |c, _| c.post(&theirs).is_some())
        });
        assert!(cache.read_with(cx, |c, _| c.is_missing(&id("unknown"))));
    }
}
