use proscenium_core::AppState;
use proscenium_core::api::{self, FollowOutcome, RemoteFollowersResult, RemoteFollowsResult};
use proscenium_core::error::CmdResult;
use proscenium_types::SocialGraphEntry;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn follow_user(
    state: State<'_, Arc<AppState>>,
    node_id: String,
    expected_pubkey: Option<String>,
) -> CmdResult<FollowOutcome> {
    api::follow_user(&state, node_id, expected_pubkey).await
}

#[tauri::command]
pub async fn unfollow_user(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<()> {
    api::unfollow_user(&state, pubkey).await
}

#[tauri::command]
pub async fn get_follows(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<SocialGraphEntry>> {
    api::get_follows(&state).await
}

#[tauri::command]
pub async fn get_followers(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<SocialGraphEntry>> {
    api::get_followers(&state).await
}

#[tauri::command]
pub async fn get_peer_node_ids(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<Vec<String>> {
    api::get_peer_node_ids(&state, pubkey).await
}

#[tauri::command]
pub async fn get_remote_follows(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<RemoteFollowsResult> {
    api::get_remote_follows(&state, pubkey).await
}

#[tauri::command]
pub async fn get_remote_followers(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<RemoteFollowersResult> {
    api::get_remote_followers(&state, pubkey).await
}
