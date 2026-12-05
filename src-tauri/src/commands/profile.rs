use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::{NodeStatus, Profile};
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn get_node_id(state: State<'_, Arc<AppState>>) -> CmdResult<String> {
    api::get_node_id(&state).await
}

#[tauri::command]
pub async fn get_pubkey(state: State<'_, Arc<AppState>>) -> CmdResult<String> {
    api::get_pubkey(&state).await
}

#[tauri::command]
pub async fn get_my_profile(state: State<'_, Arc<AppState>>) -> CmdResult<Option<Profile>> {
    api::get_my_profile(&state).await
}

#[tauri::command]
pub async fn save_my_profile(
    state: State<'_, Arc<AppState>>,
    display_name: String,
    bio: String,
    avatar_hash: Option<String>,
    avatar_ticket: Option<String>,
    visibility: String,
) -> CmdResult<()> {
    api::save_my_profile(
        &state,
        display_name,
        bio,
        avatar_hash,
        avatar_ticket,
        visibility,
    )
    .await
}

#[tauri::command]
pub async fn get_remote_profile(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<Option<Profile>> {
    api::get_remote_profile(&state, pubkey).await
}

#[tauri::command]
pub async fn get_node_status(state: State<'_, Arc<AppState>>) -> CmdResult<NodeStatus> {
    api::get_node_status(&state).await
}
