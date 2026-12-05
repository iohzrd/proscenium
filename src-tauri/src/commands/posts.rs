use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::{MediaAttachment, Post};
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn repost(
    state: State<'_, Arc<AppState>>,
    target_post_id: String,
    target_author: String,
) -> CmdResult<Post> {
    api::repost(&state, target_post_id, target_author).await
}

#[tauri::command]
pub async fn create_post(
    state: State<'_, Arc<AppState>>,
    content: String,
    media: Option<Vec<MediaAttachment>>,
    reply_to: Option<String>,
    reply_to_author: Option<String>,
    quote_of: Option<String>,
    quote_of_author: Option<String>,
) -> CmdResult<Post> {
    api::create_post(
        &state,
        content,
        media,
        reply_to,
        reply_to_author,
        quote_of,
        quote_of_author,
    )
    .await
}

#[tauri::command]
pub async fn unrepost(state: State<'_, Arc<AppState>>, target_post_id: String) -> CmdResult<()> {
    api::unrepost(&state, target_post_id).await
}

#[tauri::command]
pub async fn delete_post(state: State<'_, Arc<AppState>>, id: String) -> CmdResult<()> {
    api::delete_post(&state, id).await
}

#[tauri::command]
pub async fn get_feed(
    state: State<'_, Arc<AppState>>,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<String>,
) -> CmdResult<Vec<Post>> {
    api::get_feed(&state, limit, before, before_id).await
}

#[tauri::command]
pub async fn get_user_posts(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<String>,
    media_filter: Option<String>,
) -> CmdResult<Vec<Post>> {
    api::get_user_posts(&state, pubkey, limit, before, before_id, media_filter).await
}

#[tauri::command]
pub async fn get_post(state: State<'_, Arc<AppState>>, id: String) -> CmdResult<Option<Post>> {
    api::get_post(&state, id).await
}

#[tauri::command]
pub async fn get_replies(
    state: State<'_, Arc<AppState>>,
    target_post_id: String,
    limit: Option<u32>,
    after: Option<u64>,
    after_id: Option<String>,
) -> CmdResult<Vec<Post>> {
    api::get_replies(&state, target_post_id, limit, after, after_id).await
}
