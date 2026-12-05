use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::{FrontendSyncResult, SyncStatus};
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn sync_posts(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<FrontendSyncResult> {
    api::sync_posts(&state, pubkey).await
}

#[tauri::command]
pub async fn get_sync_status(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<SyncStatus> {
    api::get_sync_status(&state, pubkey).await
}

#[tauri::command]
pub async fn sync_all_peers(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::sync_all_peers(&state).await
}
