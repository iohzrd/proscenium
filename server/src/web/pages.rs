use super::layout;
use super::media::media_href;
use super::report::report_href;
use crate::api::{AppState, clamp_offset, internal_error};
use crate::content::{extract_hashtags, fts_query, normalize_hashtag};
use crate::storage::{AuthorCard, PageStart, PostStats};
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::get;
use maud::html;
use protocol::links::{post_link, post_page_path, profile_link, user_page_path};
use protocol::{BlobHash, Id, MediaAttachment, Post, Pubkey};
use serde::Deserialize;
use std::collections::HashMap;

/// Posts per page on the feed, profile and hashtag pages.
const PAGE_POSTS: i64 = 50;
/// Users per page on the user list.
const PAGE_USERS: i64 = 50;
/// Full-text matches read for one hashtag page before posts without the hashtag are
/// filtered out.
const HASHTAG_CANDIDATES: i64 = 200;
/// Most replies shown under a post.
const PAGE_REPLIES: i64 = 100;

// --- What a page of posts shows beside the posts ---

/// What the posts of a page are shown with, each read in one query.
#[derive(Default)]
struct View {
    /// Name and avatar of the authors of the posts and of the posts they quote.
    authors: HashMap<Pubkey, AuthorCard>,
    stats: HashMap<(Pubkey, Id), PostStats>,
    /// The content types of the attachments and posters whose files the server holds.
    /// Empty if the server serves no media.
    media: HashMap<BlobHash, String>,
    /// The quoted posts that are stored.
    quoted: HashMap<(Pubkey, Id), Post>,
}

impl View {
    async fn load(state: &AppState, posts: &[&Post]) -> Result<Self, StatusCode> {
        let storage = &state.storage;
        let quoted_keys: Vec<(&Pubkey, &Id)> = posts
            .iter()
            .filter_map(|post| Some((post.quote_of_author.as_ref()?, post.quote_of.as_ref()?)))
            .collect();
        let quoted = storage
            .get_posts_by_keys(&quoted_keys)
            .await
            .map_err(internal_error)?;
        let shown = || posts.iter().copied().chain(quoted.values());

        let mut authors: Vec<Pubkey> = shown().map(|post| post.author.clone()).collect();
        authors.sort_unstable();
        authors.dedup();
        let authors = storage
            .get_author_cards(&authors)
            .await
            .map_err(internal_error)?;

        let media = if state.media.is_some() {
            let hashes: Vec<BlobHash> = shown()
                .flat_map(|post| &post.media)
                .flat_map(|attachment| {
                    let poster = attachment.poster.as_ref().map(|poster| poster.hash.clone());
                    std::iter::once(attachment.hash.clone()).chain(poster)
                })
                .collect();
            storage
                .get_media_types(&hashes)
                .await
                .map_err(internal_error)?
        } else {
            HashMap::new()
        };

        let keys: Vec<(&Pubkey, &Id)> = posts.iter().map(|p| (&p.author, &p.id)).collect();
        let stats = storage
            .get_post_stats_batch(&keys)
            .await
            .map_err(internal_error)?;
        Ok(Self {
            authors,
            stats,
            media,
            quoted,
        })
    }

    fn name(&self, pubkey: &Pubkey) -> Option<&str> {
        self.authors.get(pubkey)?.display_name.as_deref()
    }

    /// The name of `pubkey`, or their shortened key.
    fn name_or_key(&self, pubkey: &Pubkey) -> String {
        self.name(pubkey)
            .map_or_else(|| layout::short_pubkey(pubkey), str::to_string)
    }

    /// The avatar of `pubkey`, if the server holds and serves it.
    fn avatar(&self, pubkey: &Pubkey) -> Option<&BlobHash> {
        let avatar = self.authors.get(pubkey)?.avatar.as_ref()?;
        self.media.contains_key(avatar).then_some(avatar)
    }

    /// The kind of the stored file of `hash`: `image`, `video` or `audio`.
    fn kind(&self, hash: &BlobHash) -> Option<&str> {
        self.media.get(hash)?.split('/').next()
    }

    /// The picture that stands for `post` where its link is shared: its first picture or
    /// the poster of its first video.
    fn picture<'a>(&self, post: &'a Post) -> Option<&'a BlobHash> {
        post.media.iter().find_map(|attachment| {
            let poster = attachment.poster.as_ref().map(|poster| &poster.hash);
            [Some(&attachment.hash), poster]
                .into_iter()
                .flatten()
                .find(|hash| self.kind(hash) == Some("image"))
        })
    }
}

/// The avatars of the users on a page are served like the media of posts, so their
/// types are looked up with them.
async fn load_avatars(state: &AppState, view: &mut View) -> Result<(), StatusCode> {
    if state.media.is_none() {
        return Ok(());
    }
    let avatars: Vec<BlobHash> = view
        .authors
        .values()
        .filter_map(|card| card.avatar.clone())
        .collect();
    let types = state
        .storage
        .get_media_types(&avatars)
        .await
        .map_err(internal_error)?;
    view.media.extend(types);
    Ok(())
}

async fn load_view(state: &AppState, posts: &[&Post]) -> Result<View, StatusCode> {
    let mut view = View::load(state, posts).await?;
    load_avatars(state, &mut view).await?;
    Ok(view)
}

// --- Rendering ---

/// The avatar of a user as a link to their page: the picture, or the first letter of
/// their name (of their key without a name) on a disc.
fn avatar(pubkey: &Pubkey, name: Option<&str>, picture: Option<&BlobHash>) -> maud::Html {
    let letter = name
        .and_then(|name| name.trim().chars().next())
        .map_or_else(
            || pubkey.to_string()[..2].to_uppercase(),
            |first| first.to_uppercase().collect(),
        );
    html! {
        a.avatar href=(user_page_path(pubkey)) aria-hidden="true" tabindex="-1" {
            @if let Some(hash) = picture {
                img src=(media_href(hash)) alt="" loading="lazy";
            } @else {
                span { (letter) }
            }
        }
    }
}

/// `bytes` as a file size: `512 B`, `1.5 KB`, `20 MB`.
fn file_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1000.0;
    let mut unit = 0;
    while size >= 999.95 && unit + 1 < UNITS.len() {
        size /= 1000.0;
        unit += 1;
    }
    if size < 10.0 {
        format!("{size:.1} {}", UNITS[unit])
    } else {
        format!("{size:.0} {}", UNITS[unit])
    }
}

/// The attachments of `post`: pictures and videos in a grid, sounds as players, and
/// every other file, or a file the server does not hold, by name and size.
fn render_attachments(post: &Post, view: &View) -> maud::Html {
    /// How an attachment is shown.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Shown {
        Visual,
        Sound,
        File,
    }
    let of_kind = |shown: Shown| {
        post.media.iter().filter(move |attachment| {
            shown
                == match view.kind(&attachment.hash) {
                    Some("image" | "video") => Shown::Visual,
                    Some("audio") => Shown::Sound,
                    _ => Shown::File,
                }
        })
    };
    let visual: Vec<&MediaAttachment> = of_kind(Shown::Visual).collect();
    let name = |attachment: &MediaAttachment| {
        if attachment.filename.trim().is_empty() {
            "Attachment".to_string()
        } else {
            attachment.filename.clone()
        }
    };
    html! {
        @if !visual.is_empty() {
            div.media.media-one[visual.len() == 1] {
                @for attachment in &visual {
                    @let src = media_href(&attachment.hash);
                    @if view.kind(&attachment.hash) == Some("image") {
                        a href=(src) target="_blank" rel="noopener" {
                            img src=(src) alt=(name(attachment)) loading="lazy";
                        }
                    } @else {
                        @let poster = attachment.poster.as_ref()
                            .filter(|poster| view.kind(&poster.hash) == Some("image"))
                            .map(|poster| media_href(&poster.hash));
                        video controls playsinline src=(src) poster=[poster.as_deref()]
                            preload=(if poster.is_some() { "none" } else { "metadata" }) {}
                    }
                }
            }
        }
        @for attachment in of_kind(Shown::Sound) {
            div.sound {
                span.file-name { (name(attachment)) }
                audio controls preload="none" src=(media_href(&attachment.hash)) {}
            }
        }
        @for attachment in of_kind(Shown::File) {
            div.file {
                span.file-name { (name(attachment)) }
                span.file-size { (file_size(attachment.size)) }
            }
        }
    }
}

/// How a post is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// In a list.
    Listed,
    /// The post its page is about: larger, without a link to itself.
    Focus,
    /// Inside the post that quotes it: without its own quoted post and counts.
    Quoted,
}

fn render_post(post: &Post, view: &View, shape: Shape) -> maud::Html {
    let name = view.name(&post.author);
    let short_key = layout::short_pubkey(&post.author);
    let page = post_page_path(&post.author, &post.id);
    let repost = post.quote_of.is_some() && post.content.is_empty() && post.media.is_empty();
    let quoted = match (&post.quote_of_author, &post.quote_of) {
        (Some(author), Some(id)) => Some((author, id)),
        _ => None,
    };
    let class = match shape {
        Shape::Listed => "post",
        Shape::Focus => "post focus",
        Shape::Quoted => "post quoted",
    };

    html! {
        article class=(class) {
            (avatar(&post.author, name, view.avatar(&post.author)))
            div.post-body {
                div.post-header {
                    a.post-author href=(user_page_path(&post.author)) {
                        (name.unwrap_or(&short_key))
                    }
                    @if name.is_some() {
                        span.post-pubkey { (short_key) }
                    }
                    a.post-time href=(page) { (layout::format_time(post.timestamp)) }
                }
                @if let (Some(reply_to), Some(reply_to_author)) = (&post.reply_to, &post.reply_to_author) {
                    p.post-context {
                        "Replying to "
                        a href=(post_page_path(reply_to_author, reply_to)) {
                            (view.name(reply_to_author).unwrap_or("a post"))
                        }
                    }
                }
                @if repost {
                    p.post-context { "Reposted" }
                }
                @if !post.content.is_empty() {
                    p.post-content { (layout::render_content(&post.content)) }
                }
                (render_attachments(post, view))
                @if let Some((author, id)) = quoted {
                    @match view.quoted.get(&(author.clone(), id.clone())) {
                        Some(quoted) if shape != Shape::Quoted => {
                            (render_post(quoted, view, Shape::Quoted))
                        }
                        _ => {
                            p.post-context {
                                @if repost { "of " } @else { "Quoting " }
                                a href=(post_page_path(author, id)) { "a post" }
                            }
                        }
                    }
                }
                @if shape != Shape::Quoted {
                    @if let Some(s) = view.stats.get(&(post.author.clone(), post.id.clone())) {
                        div.post-stats {
                            @for (count, one, many) in [
                                (s.replies, "reply", "replies"),
                                (s.quotes, "quote", "quotes"),
                                (s.reposts, "repost", "reposts"),
                                (s.likes, "like", "likes"),
                            ] {
                                @if count > 0 {
                                    span { (count) " " (if count == 1 { one } else { many }) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn render_posts(posts: &[Post], view: &View) -> maud::Html {
    html! {
        div.posts {
            @for post in posts {
                (render_post(post, view, Shape::Listed))
            }
        }
    }
}

/// The bar that offers to open `preview`'s subject in the app.
fn open_in_app(preview: &layout::Preview, what: &str) -> maud::Html {
    html! {
        div.open-in-app {
            span { "Have Proscenium? Open this " (what) " there to reply or follow." }
            a.btn href=(preview.app_link) { "Open in app" }
        }
    }
}

/// The address of the file of `hash` on this server.
fn media_url(state: &AppState, hash: &BlobHash) -> String {
    layout::absolute_url(&state.config.server.public_url, &media_href(hash))
}

// --- Feed page ---

/// Where a page of posts starts: after the post `before_id` with the timestamp `before`
/// (`PageStart`), the last post of the page before.
#[derive(Deserialize)]
struct FeedParams {
    before: Option<i64>,
    before_id: Option<Id>,
}

impl FeedParams {
    fn page_start(self) -> Option<PageStart> {
        PageStart::from_params(self.before, self.before_id)
    }
}

/// The query of the link to the page after the one that ends with `last`.
fn older_posts_query(last: &Post) -> String {
    format!("?before={}&before_id={}", last.timestamp, last.id)
}

async fn feed_page(
    State(state): State<AppState>,
    Query(params): Query<FeedParams>,
) -> Result<Html<String>, StatusCode> {
    let posts = state
        .storage
        .get_feed(PAGE_POSTS, params.page_start().as_ref(), None)
        .await
        .map_err(internal_error)?;
    let view = load_view(&state, &posts.iter().collect::<Vec<_>>()).await?;

    let content = html! {
        h1.section-title { "Latest Posts" }
        @if posts.is_empty() {
            p.empty { "No posts yet. Be the first!" }
        } @else {
            (render_posts(&posts, &view))
            @if let Some(last) = posts.last() {
                a.load-more href=(format!("/{}", older_posts_query(last))) { "Load older posts" }
            }
        }
    };

    Ok(Html(
        layout::page("Arc", &state.config.server.name, content).into_string(),
    ))
}

// --- User profile ---

async fn user_page(
    State(state): State<AppState>,
    Path(pubkey): Path<Pubkey>,
    Query(params): Query<FeedParams>,
) -> Result<Html<String>, StatusCode> {
    let user = state
        .storage
        .get_user_info(&pubkey)
        .await
        .map_err(internal_error)?
        .ok_or(StatusCode::NOT_FOUND)?;

    // Empty unless the registration is public.
    let posts = state
        .storage
        .get_user_posts(&user.pubkey, PAGE_POSTS, params.page_start().as_ref())
        .await
        .map_err(internal_error)?;

    let mut view = View::load(&state, &posts.iter().collect::<Vec<_>>()).await?;
    // A user without posts on the page is shown with their avatar too.
    if !view.authors.contains_key(&user.pubkey) {
        let cards = state
            .storage
            .get_author_cards(std::slice::from_ref(&user.pubkey))
            .await
            .map_err(internal_error)?;
        view.authors.extend(cards);
    }
    load_avatars(&state, &mut view).await?;

    let server_name = &state.config.server.name;
    let display_name = user.display_name.as_deref().filter(|n| !n.is_empty());
    let display = display_name.unwrap_or("Anonymous");
    let is_public = user.visibility == "public";

    // The link names a device of the user, through which the app can follow them.
    let devices = state
        .storage
        .get_device_node_ids(&user.pubkey)
        .await
        .map_err(internal_error)?
        .unwrap_or_default();
    let bio = user.bio.as_deref().unwrap_or_default();
    let preview = layout::Preview {
        kind: "profile",
        title: format!("{display} ({})", layout::short_pubkey(&user.pubkey)),
        description: if bio.trim().is_empty() {
            format!("{display} on Proscenium, a peer-to-peer social network.")
        } else {
            layout::preview_description(bio)
        },
        url: layout::absolute_url(
            &state.config.server.public_url,
            &user_page_path(&user.pubkey),
        ),
        app_link: profile_link(&user.pubkey, devices.first()),
        image: view
            .avatar(&user.pubkey)
            .map(|hash| media_url(&state, hash)),
        large_image: false,
    };

    let content = html! {
        div.profile-header {
            (avatar(&user.pubkey, display_name, view.avatar(&user.pubkey)))
            div.profile-text {
                h1.profile-name { (display) }
                p.profile-pubkey { (user.pubkey) }
                @if let Some(bio) = user.bio.as_deref().filter(|b| !b.is_empty()) {
                    p.profile-bio { (bio) }
                }
                div.profile-stats {
                    @if is_public {
                        span { strong { (user.post_count) } " posts" }
                    }
                    span { "Joined " (layout::format_time(u64::try_from(user.registered_at).unwrap_or(0))) }
                    a.report-link href=(report_href(&user.pubkey, None)) rel="nofollow" { "Report" }
                }
            }
        }
        (open_in_app(&preview, "profile"))
        @if !is_public {
            p.empty { "This user's posts are not publicly visible." }
        } @else if posts.is_empty() {
            p.empty { "No posts yet." }
        } @else {
            (render_posts(&posts, &view))
            @if let Some(last) = posts.last() {
                a.load-more href=(format!("{}{}", user_page_path(&user.pubkey), older_posts_query(last))) {
                    "Load older posts"
                }
            }
        }
    };

    Ok(Html(
        layout::page_with_preview(server_name, &preview, content).into_string(),
    ))
}

// --- Single post ---

/// One post, under the post it answers and above its replies, oldest first. Responds 404
/// unless the post is stored and its author has an active public registration.
async fn post_page(
    State(state): State<AppState>,
    Path((author, post_id)): Path<(Pubkey, Id)>,
) -> Result<Html<String>, StatusCode> {
    let storage = &state.storage;
    let post = storage
        .get_post(&author, &post_id)
        .await
        .map_err(internal_error)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let parent = match (&post.reply_to_author, &post.reply_to) {
        (Some(author), Some(id)) => storage.get_post(author, id).await.map_err(internal_error)?,
        _ => None,
    };
    let replies = storage
        .get_replies(&post.author, &post.id, PAGE_REPLIES)
        .await
        .map_err(internal_error)?;

    let shown: Vec<&Post> = parent.iter().chain([&post]).chain(&replies).collect();
    let view = load_view(&state, &shown).await?;
    let server_name = &state.config.server.name;
    let display_name = view.name(&post.author).unwrap_or("Anonymous");

    let description = if !post.content.trim().is_empty() {
        layout::preview_description(&post.content)
    } else if post.quote_of.is_some() {
        format!("A repost by {display_name} on Proscenium.")
    } else {
        format!("A post by {display_name} on Proscenium.")
    };
    let picture = view.picture(&post);
    let preview = layout::Preview {
        kind: "article",
        title: format!("Post by {display_name}"),
        description,
        url: layout::absolute_url(
            &state.config.server.public_url,
            &post_page_path(&post.author, &post.id),
        ),
        app_link: post_link(&post.author, &post.id),
        image: picture
            .or_else(|| view.avatar(&post.author))
            .map(|hash| media_url(&state, hash)),
        large_image: picture.is_some(),
    };

    let content = html! {
        @if let Some(parent) = &parent {
            div.posts.thread-parent { (render_post(parent, &view, Shape::Listed)) }
        }
        (render_post(&post, &view, Shape::Focus))
        div.post-meta {
            span { "Posted " (layout::format_time(post.timestamp)) }
            a.report-link href=(report_href(&post.author, Some(&post.id))) rel="nofollow" {
                "Report"
            }
        }
        (open_in_app(&preview, "post"))
        @if !replies.is_empty() {
            h2.section-title {
                @if replies.len() == 1 { "1 reply" } @else { (replies.len()) " replies" }
            }
            (render_posts(&replies, &view))
            @if replies.len() as i64 == PAGE_REPLIES {
                p.empty { "The app shows the replies after these." }
            }
        }
    };

    Ok(Html(
        layout::page_with_preview(server_name, &preview, content).into_string(),
    ))
}

// --- Trending ---

#[derive(Deserialize)]
struct TrendingParams {
    tag: Option<String>,
}

/// Posts that contain the hashtag `tag`. The full-text index is queried for the tag
/// name as a phrase; matches that contain the words but not the hashtag are removed.
/// Responds 400 if `tag` is not a hashtag name.
async fn tag_page(state: &AppState, tag: &str) -> Result<Html<String>, StatusCode> {
    let tag = normalize_hashtag(tag).ok_or(StatusCode::BAD_REQUEST)?;
    let query = fts_query(&tag).ok_or(StatusCode::BAD_REQUEST)?;
    let (candidates, _total) = state
        .storage
        .search_posts(&query, HASHTAG_CANDIDATES, 0)
        .await
        .map_err(internal_error)?;
    let posts: Vec<Post> = candidates
        .into_iter()
        .filter(|post| extract_hashtags(&post.content).contains(&tag))
        .take(PAGE_POSTS as usize)
        .collect();
    let view = load_view(state, &posts.iter().collect::<Vec<_>>()).await?;

    let content = html! {
        h1.section-title { "#" (tag) }
        @if posts.is_empty() {
            p.empty { "No posts found with this tag." }
        } @else {
            (render_posts(&posts, &view))
        }
    };

    Ok(Html(
        layout::page(&format!("#{tag}"), &state.config.server.name, content).into_string(),
    ))
}

async fn trending_page(
    State(state): State<AppState>,
    Query(params): Query<TrendingParams>,
) -> Result<Html<String>, StatusCode> {
    if let Some(tag) = &params.tag {
        return tag_page(&state, tag).await;
    }

    let tags = state
        .storage
        .get_trending_hashtags(30)
        .await
        .map_err(internal_error)?;

    let content = html! {
        h1.section-title { "Trending" }
        @if tags.is_empty() {
            p.empty { "No trending topics yet." }
        } @else {
            ul.tag-list {
                @for tag in &tags {
                    li.tag-item {
                        a.tag-name href=(layout::tag_href(&tag.tag)) {
                            "#" (tag.tag)
                        }
                        span.tag-stats {
                            (tag.post_count) " posts by " (tag.unique_authors) " users"
                        }
                    }
                }
            }
        }
    };

    Ok(Html(
        layout::page("Trending", &state.config.server.name, content).into_string(),
    ))
}

// --- Users list ---

#[derive(Deserialize)]
struct UsersParams {
    offset: Option<i64>,
}

async fn users_page(
    State(state): State<AppState>,
    Query(params): Query<UsersParams>,
) -> Result<Html<String>, StatusCode> {
    let offset = clamp_offset(params.offset);
    let (users, total) = state
        .storage
        .list_users(PAGE_USERS, offset)
        .await
        .map_err(internal_error)?;
    let pubkeys: Vec<Pubkey> = users.iter().map(|user| user.pubkey.clone()).collect();
    let mut view = View {
        authors: state
            .storage
            .get_author_cards(&pubkeys)
            .await
            .map_err(internal_error)?,
        ..View::default()
    };
    load_avatars(&state, &mut view).await?;

    let server_name = &state.config.server.name;
    let next_offset = offset.saturating_add(PAGE_USERS);
    let has_more = next_offset < total;

    let content = html! {
        h1.section-title { "Users (" (total) ")" }
        @if users.is_empty() {
            p.empty { "No registered users yet." }
        } @else {
            @for user in &users {
                @let name = user.display_name.as_deref().filter(|n| !n.is_empty());
                div.user-card {
                    (avatar(&user.pubkey, name, view.avatar(&user.pubkey)))
                    a.user-text href=(user_page_path(&user.pubkey)) {
                        div.user-name { (view.name_or_key(&user.pubkey)) }
                        @if let Some(bio) = user.bio.as_deref().filter(|b| !b.is_empty()) {
                            p.user-bio { (bio) }
                        }
                        p.user-meta {
                            @if user.visibility == "public" {
                                (user.post_count) " posts"
                            } @else {
                                "Listed"
                            }
                        }
                    }
                }
            }
            @if has_more {
                a.load-more href=(format!("/users?offset={next_offset}")) { "Load more" }
            }
        }
    };

    Ok(Html(
        layout::page("Users", server_name, content).into_string(),
    ))
}

// --- Route builder ---

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(feed_page))
        .route("/user/{pubkey}", get(user_page))
        .route("/post/{author}/{id}", get(post_page))
        .route("/trending", get(trending_page))
        .route("/users", get(users_page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_sizes_are_short() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.0 KB"),
            (1500, "1.5 KB"),
            (20_000_000, "20 MB"),
            (999_949, "1000 KB"),
            (999_999_999, "1.0 GB"),
            (52_428_800, "52 MB"),
        ] {
            assert_eq!(file_size(bytes), text, "{bytes}");
        }
    }
}
