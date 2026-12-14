use crate::bridge::Node;
use crate::pictures::{self, Fit, Pictures};
#[cfg(not(target_os = "ios"))]
use crate::player::{Player, PlayerEvent};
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

/// Delay of a reload of all post counts after an event that names no post: a sync sends
/// many such events in a row.
const ENGAGEMENT_RELOAD_DELAY: Duration = Duration::from_millis(500);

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
    /// The blocked users among the profiles loaded: their avatars are neither loaded nor
    /// shown, so that one deleted with their content (`api::delete_blocked_user_content`)
    /// is not downloaded again.
    blocked: HashSet<Pubkey>,
    /// Keyed by blob ticket.
    media: HashMap<String, Media>,
    pictures: Entity<Pictures>,
    /// Keyed by post id.
    engagement: HashMap<Id, Engagement>,
    /// Posts with an action of the user in progress.
    acting: HashSet<Id>,
    /// The post whose link is being copied or was copied a moment ago.
    link_copy: Option<(Id, LinkCopy)>,
    _link_copy: Option<Task<()>>,
    /// A scheduled reload of all post counts.
    engagement_reload: Option<Task<()>>,
    /// Pubkeys offered for mentions in every composer: follows and followers.
    mention_users: Vec<Pubkey>,
    /// Whether posts and users can be reported (`reload_reporting`).
    reporting: bool,
    /// Quoted, reposted and replied-to posts by id.
    posts: HashMap<Id, Stored>,
    /// Video and audio players by blob ticket.
    #[cfg(not(target_os = "ios"))]
    players: HashMap<String, (Entity<Player>, Subscription)>,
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
        Self {
            profiles: HashMap::new(),
            requested_profiles: HashSet::new(),
            blocked: HashSet::new(),
            media: HashMap::new(),
            pictures: cx.new(Pictures::new),
            engagement: HashMap::new(),
            acting: HashSet::new(),
            link_copy: None,
            _link_copy: None,
            engagement_reload: None,
            mention_users: Vec::new(),
            reporting: false,
            posts: HashMap::new(),
            #[cfg(not(target_os = "ios"))]
            players: HashMap::new(),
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
        if let Some((player, _)) = self.players.remove(&attachment.ticket)
            && let Some(path) = player.read(cx).path()
            && let Err(e) = std::fs::remove_file(path)
        {
            log::debug!("removing {}: {e}", path.display());
        }
        self.start_player(attachment, true, window, cx);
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
            }
            PlayerEvent::Closed => {
                cache.players.retain(|_, (open, _)| *open != player);
                if let Some(path) = player.read(cx).path()
                    && let Err(e) = std::fs::remove_file(path)
                {
                    log::debug!("removing {}: {e}", path.display());
                }
                cx.notify();
            }
        });
        self.players.insert(ticket, (player, events));
        cx.notify();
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
                .map_err(|e| format!("Cannot create a directory to play from: {e}"))?;
            let on_quit = cx.on_app_quit(|cache, _| {
                cache.players.clear();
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

    /// Whether the post `id` was looked up and is not stored.
    pub fn is_missing(&self, id: &Id) -> bool {
        matches!(self.posts.get(id), Some(Stored::Missing))
    }

    /// Look up again the posts that were not stored, as they may have arrived since.
    pub fn reload_missing(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<Id> = self
            .posts
            .iter()
            .filter(|(_, stored)| matches!(stored, Stored::Missing))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &missing {
            self.posts.remove(id);
        }
        self.load_posts(missing, cx);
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
                for (ticket, max_size) in found.iter().flat_map(|p| auto_loaded_pictures(&p.media))
                {
                    this.load_image(ticket, Some(max_size), cx);
                }
                for post in found {
                    this.posts
                        .insert(post.id.clone(), Stored::Found(Box::new(post)));
                }
                for id in requested {
                    if let Some(stored @ Stored::Loading) = this.posts.get_mut(&id) {
                        *stored = Stored::Missing;
                    }
                }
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

    /// Load the counts and the bookmark state of the posts `ids` from storage.
    pub fn load_engagement(&mut self, ids: impl IntoIterator<Item = Id>, cx: &mut Context<Self>) {
        let ids: Vec<Id> = ids.into_iter().collect();
        if ids.is_empty() {
            return;
        }
        let lookup = Node::global(cx).call(move |state| async move {
            let mut found = Vec::with_capacity(ids.len());
            for id in ids {
                let counts = api::get_post_counts(&state, id.clone()).await?;
                let bookmarked = api::is_bookmarked(&state, id.clone()).await?;
                let deleted = api::is_post_deleted(&state, id.clone()).await?;
                found.push((id, counts, bookmarked, deleted));
            }
            Ok(found)
        });
        cx.spawn(async move |this, cx| match lookup.await {
            Ok(found) => {
                let _ = this.update(cx, |this, cx| {
                    for (id, counts, bookmarked, deleted) in found {
                        let error = this.engagement.remove(&id).and_then(|e| e.error);
                        this.engagement.insert(
                            id,
                            Engagement {
                                counts,
                                bookmarked,
                                deleted,
                                error,
                            },
                        );
                    }
                    cx.notify();
                });
            }
            Err(e) => log::warn!("loading post counts: {e}"),
        })
        .detach();
    }

    /// Show `error` under the post `post_id`.
    pub fn set_error(&mut self, post_id: &Id, error: SharedString, cx: &mut Context<Self>) {
        if let Some(engagement) = self.engagement.get_mut(post_id) {
            engagement.error = Some(error);
            cx.notify();
        }
    }

    /// Load the engagement of every post loaded before again, after an event that does not
    /// name the post. Reloads requested within `ENGAGEMENT_RELOAD_DELAY` of each other
    /// run once.
    pub fn reload_engagement(&mut self, cx: &mut Context<Self>) {
        if self.engagement_reload.is_some() {
            return;
        }
        let timer = cx.background_executor().timer(ENGAGEMENT_RELOAD_DELAY);
        self.engagement_reload = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                this.engagement_reload = None;
                let ids: Vec<Id> = this.engagement.keys().cloned().collect();
                this.load_engagement(ids, cx);
            });
        }));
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
                        let name = match (action, undo) {
                            (PostAction::Like, false) => "Like",
                            (PostAction::Like, true) => "Unlike",
                            (PostAction::Repost, false) => "Repost",
                            (PostAction::Repost, true) => "Undoing the repost",
                            (PostAction::Bookmark, _) => "Bookmark",
                        };
                        if let Some(engagement) = this.engagement.get_mut(&id) {
                            engagement.error = Some(format!("{name} failed: {e}").into());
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

    /// Load the stored profiles of `pubkeys` that were not requested before, and their
    /// avatars, except those of blocked users.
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
        let node = Node::global(cx);
        let own = node.pubkey().clone();
        let lookup = node.call(move |state| async move {
            let mut found = Vec::new();
            for pubkey in missing {
                let profile = if pubkey == own {
                    api::get_my_profile(&state).await
                } else {
                    api::get_remote_profile(&state, pubkey.clone()).await
                };
                let blocked = pubkey != own
                    && api::is_blocked(&state, pubkey.clone())
                        .await
                        .unwrap_or(false);
                match profile {
                    Ok(profile) => found.push((pubkey, profile, blocked)),
                    Err(e) => log::warn!("profile of {}: {e}", short_id(&pubkey)),
                }
            }
            Ok(found)
        });
        cx.spawn(async move |this, cx| {
            let Ok(found) = lookup.await else { return };
            let _ = this.update(cx, |this, cx| {
                for (pubkey, profile, blocked) in found {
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
            self.load_image(ticket.clone(), None, cx);
        }
        self.requested_profiles.insert(pubkey.clone());
        self.profiles.insert(pubkey, profile);
        cx.notify();
    }

    /// Load the profile of `pubkey` again, after it changed or the user was blocked or
    /// unblocked.
    pub fn reload_profile(&mut self, pubkey: Pubkey, cx: &mut Context<Self>) {
        if pubkey == *Node::global(cx).pubkey() {
            // The own profile's visibility decides with the servers whether Report shows.
            self.reload_reporting(cx);
        }
        self.requested_profiles.remove(&pubkey);
        self.load_profiles([pubkey], cx);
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
        self.media.insert(ticket.clone(), Media::Loading);
        let fetch_ticket = ticket.clone();
        let fetch = Node::global(cx).call(move |state| async move {
            api::fetch_blob_bytes(&state, fetch_ticket, max_size).await
        });
        cx.spawn(async move |this, cx| {
            let media = match fetch.await {
                Ok(bytes) => match probe_image(&bytes) {
                    Some((_, size)) => Media::Ready(size),
                    None => Media::Failed("unsupported image format".into()),
                },
                Err(e) => Media::Failed(e.to_string().into()),
            };
            let _ = this.update(cx, |this, cx| {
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
                        None => Media::Failed("unsupported image format".into()),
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
