use super::page_cursor;
use crate::constants::{DEFAULT_FEED_LIMIT, DEFAULT_REPLY_LIMIT};
use crate::error::CmdResult;
use crate::state::AppState;
use crate::types::PostScope;
use protocol::{
    Id, MediaAttachment, Post, Pubkey, Signature, now_millis, sign_delete_post, sign_post,
    validate_post,
};
use std::sync::Arc;

/// Publish a repost of `target_post_id`: a post with `quote_of` set, no text and no media.
/// Returns an error if the local user already has a repost of that post.
pub async fn repost(
    state: &Arc<AppState>,
    target_post_id: Id,
    target_author: Pubkey,
) -> CmdResult<Post> {
    let (author, master_key) = {
        let id = state.identity.read().await;
        (id.master_pubkey.clone(), id.master_key.clone())
    };
    let mut post = Post {
        // Set by `sign_post` from the other fields.
        id: Id::default(),
        author,
        content: String::new(),
        timestamp: now_millis(),
        media: vec![],
        reply_to: None,
        reply_to_author: None,
        quote_of: Some(target_post_id),
        quote_of_author: Some(target_author),
        signature: Signature::default(),
    };
    sign_post(&mut post, &master_key);
    validate_post(&post)?;
    // Checked and stored at once: a second tap while the first repost is stored gets
    // this error rather than a second repost.
    if !state.storage.insert_repost(&post).await? {
        return Err("post is already reposted".into());
    }
    state.gossip().broadcast_post(&post).await?;
    Ok(post)
}

/// The fields of a post the local user writes; the rest are set by `create_post`.
#[derive(Debug, Default)]
pub struct NewPost {
    pub content: String,
    pub media: Vec<MediaAttachment>,
    pub reply_to: Option<Id>,
    pub reply_to_author: Option<Pubkey>,
    pub quote_of: Option<Id>,
    pub quote_of_author: Option<Pubkey>,
}

impl NewPost {
    /// A post of `content` alone: no media, not a reply and not a quote.
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            ..Self::default()
        }
    }
}

/// Sign, store and broadcast a post of the local user.
pub async fn create_post(state: &Arc<AppState>, new: NewPost) -> CmdResult<Post> {
    let NewPost {
        content,
        media,
        reply_to,
        reply_to_author,
        quote_of,
        quote_of_author,
    } = new;
    let (author, master_key) = {
        let id = state.identity.read().await;
        (id.master_pubkey.clone(), id.master_key.clone())
    };
    let media_count = media.len();
    let mut post = Post {
        // Set by `sign_post` from the other fields.
        id: Id::default(),
        author,
        content,
        timestamp: now_millis(),
        media,
        reply_to,
        reply_to_author,
        quote_of,
        quote_of_author,
        signature: Signature::default(),
    };
    sign_post(&mut post, &master_key);
    // Rejects oversized content, invalid media and malformed `reply_to` / `quote_of`
    // ids and authors before anything is stored or sent.
    validate_post(&post)?;
    state.storage.insert_post(&post).await?;
    log::info!(
        "[post] created post {} ({} media attachments)",
        post.id,
        media_count
    );
    state.gossip().broadcast_post(&post).await?;
    log::info!("[post] broadcast post {}", post.id);
    Ok(post)
}

/// Delete the local user's reposts of `target_post_id` and broadcast a delete for each.
/// Quotes of the post (posts with text or media) are kept.
pub async fn unrepost(state: &Arc<AppState>, target_post_id: Id) -> CmdResult<()> {
    let (my_id, master_key) = {
        let id = state.identity.read().await;
        (id.master_pubkey.clone(), id.master_key.clone())
    };
    let ids = state
        .storage
        .delete_repost_by_target(&my_id, &target_post_id, |id| {
            sign_delete_post(id, &my_id, &master_key)
        })
        .await?;
    // Every deleted id is broadcast even if an earlier broadcast failed.
    let mut result = Ok(());
    for id in &ids {
        let signature = sign_delete_post(id, &my_id, &master_key);
        if let Err(e) = state
            .gossip()
            .broadcast_delete(id, &my_id, &signature)
            .await
            && result.is_ok()
        {
            result = Err(e);
        }
    }
    result
}

/// Delete a post of the local user and broadcast the delete.
/// Returns an error if the local user has no stored post with this id.
pub async fn delete_post(state: &Arc<AppState>, id: Id) -> CmdResult<()> {
    let (my_id, master_key) = {
        let ident = state.identity.read().await;
        (ident.master_pubkey.clone(), ident.master_key.clone())
    };
    let signature = sign_delete_post(&id, &my_id, &master_key);
    if !state.storage.delete_post(&my_id, &id, &signature).await? {
        return Err(format!("no post {id} by the local user").into());
    }
    log::info!("[post] deleted post {id}");
    state
        .gossip()
        .broadcast_delete(&id, &my_id, &signature)
        .await?;
    log::info!("[post] broadcast delete {id}");
    Ok(())
}

/// Home feed: posts of the local user and of followed authors, newest first.
/// `before` and `before_id` are the timestamp and id of the last post of the previous page.
pub async fn get_feed(
    state: &Arc<AppState>,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<Id>,
) -> CmdResult<Vec<Post>> {
    let my_id = state.identity.read().await.master_pubkey.clone();
    let posts = state
        .storage
        .get_feed(
            &my_id,
            limit.unwrap_or(DEFAULT_FEED_LIMIT),
            page_cursor(before, &before_id),
        )
        .await?;
    log::info!("[feed] loaded {} posts", posts.len());
    Ok(posts)
}

/// Posts of `pubkey`, newest first.
/// `before` and `before_id` are the timestamp and id of the last post of the previous page.
pub async fn get_user_posts(
    state: &Arc<AppState>,
    pubkey: Pubkey,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<Id>,
    media_filter: Option<String>,
) -> CmdResult<Vec<Post>> {
    let posts = state
        .storage
        .get_posts_by_author(
            &pubkey,
            limit.unwrap_or(DEFAULT_FEED_LIMIT),
            page_cursor(before, &before_id),
            media_filter.as_deref(),
        )
        .await?;
    Ok(posts)
}

/// Most words of a search; the words after them are left out.
pub const MAX_SEARCH_WORDS: usize = 8;

/// Search the posts stored on this device: the posts of `scope` whose text contains
/// every word of `query`, without regard to case, newest first. The posts of muted and
/// blocked users are left out. A query without a word finds nothing, except among the
/// bookmarked posts, which it lists.
/// `before` and `before_id` are the timestamp and id of the last post of the previous page.
pub async fn search_posts(
    state: &Arc<AppState>,
    query: String,
    scope: PostScope,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<Id>,
) -> CmdResult<Vec<Post>> {
    let mut words: Vec<String> = Vec::new();
    for word in query.split_whitespace().map(str::to_lowercase) {
        if words.len() < MAX_SEARCH_WORDS && !words.contains(&word) {
            words.push(word);
        }
    }
    let posts = state
        .storage
        .search_posts(
            &words,
            &scope,
            limit.unwrap_or(DEFAULT_FEED_LIMIT),
            page_cursor(before, &before_id),
        )
        .await?;
    Ok(posts)
}

pub async fn get_post(state: &Arc<AppState>, id: Id) -> CmdResult<Option<Post>> {
    let post = state.storage.get_post_by_id(&id).await?;
    Ok(post)
}

/// Whether the post `id` is stored although its author deleted it, which happens only
/// if the user chose to keep deleted posts (`set_keep_deleted_posts`).
pub async fn is_post_deleted(state: &Arc<AppState>, id: Id) -> CmdResult<bool> {
    let kept = state.storage.is_post_kept(&id).await?;
    Ok(kept)
}

/// Remove from this device the post `id`, which was kept after its author deleted it.
/// Returns an error if no such post is stored.
pub async fn remove_deleted_post(state: &Arc<AppState>, id: Id) -> CmdResult<()> {
    if state.storage.delete_kept_posts(Some(&id)).await? == 0 {
        return Err(format!("no kept post {id}").into());
    }
    log::info!("[post] removed kept post {id}");
    Ok(())
}

/// Replies to `target_post_id`, oldest first.
/// `after` and `after_id` are the timestamp and id of the last reply of the previous page.
pub async fn get_replies(
    state: &Arc<AppState>,
    target_post_id: Id,
    limit: Option<u32>,
    after: Option<u64>,
    after_id: Option<Id>,
) -> CmdResult<Vec<Post>> {
    let replies = state
        .storage
        .get_replies(
            &target_post_id,
            limit.unwrap_or(DEFAULT_REPLY_LIMIT) as usize,
            page_cursor(after, &after_id),
        )
        .await?;
    Ok(replies)
}
