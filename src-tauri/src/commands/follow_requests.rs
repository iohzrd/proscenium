use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::FollowRequestEntry;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn get_follow_requests(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<Vec<FollowRequestEntry>> {
    api::get_follow_requests(&state).await
}

#[tauri::command]
pub async fn get_pending_follow_request_count(state: State<'_, Arc<AppState>>) -> CmdResult<u64> {
    api::get_pending_follow_request_count(&state).await
}

#[tauri::command]
pub async fn approve_follow_request(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<bool> {
    api::approve_follow_request(&state, pubkey).await
}

#[tauri::command]
pub async fn deny_follow_request(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<bool> {
    api::deny_follow_request(&state, pubkey).await
}
