use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::{Interaction, PostCounts};
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn like_post(
    state: State<'_, Arc<AppState>>,
    target_post_id: String,
    target_author: String,
) -> CmdResult<Interaction> {
    api::like_post(&state, target_post_id, target_author).await
}

#[tauri::command]
pub async fn unlike_post(state: State<'_, Arc<AppState>>, target_post_id: String) -> CmdResult<()> {
    api::unlike_post(&state, target_post_id).await
}

#[tauri::command]
pub async fn get_post_counts(
    state: State<'_, Arc<AppState>>,
    target_post_id: String,
) -> CmdResult<PostCounts> {
    api::get_post_counts(&state, target_post_id).await
}
