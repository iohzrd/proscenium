use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn toggle_bookmark(state: State<'_, Arc<AppState>>, post_id: String) -> CmdResult<bool> {
    api::toggle_bookmark(&state, post_id).await
}

#[tauri::command]
pub async fn is_bookmarked(state: State<'_, Arc<AppState>>, post_id: String) -> CmdResult<bool> {
    api::is_bookmarked(&state, post_id).await
}

#[tauri::command]
pub async fn mute_user(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<()> {
    api::mute_user(&state, pubkey).await
}

#[tauri::command]
pub async fn unmute_user(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<()> {
    api::unmute_user(&state, pubkey).await
}

#[tauri::command]
pub async fn is_muted(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<bool> {
    api::is_muted(&state, pubkey).await
}

#[tauri::command]
pub async fn get_muted_pubkeys(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<String>> {
    api::get_muted_pubkeys(&state).await
}

#[tauri::command]
pub async fn block_user(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<()> {
    api::block_user(&state, pubkey).await
}

#[tauri::command]
pub async fn unblock_user(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<()> {
    api::unblock_user(&state, pubkey).await
}

#[tauri::command]
pub async fn is_blocked(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<bool> {
    api::is_blocked(&state, pubkey).await
}

#[tauri::command]
pub async fn get_blocked_pubkeys(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<String>> {
    api::get_blocked_pubkeys(&state).await
}
