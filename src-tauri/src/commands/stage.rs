use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::StageState;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn create_stage(state: State<'_, Arc<AppState>>, title: String) -> CmdResult<String> {
    api::create_stage(&state, title).await
}

#[tauri::command]
pub async fn join_stage(state: State<'_, Arc<AppState>>, ticket: String) -> CmdResult<()> {
    api::join_stage(&state, ticket).await
}

#[tauri::command]
pub async fn leave_stage(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::leave_stage(&state).await
}

#[tauri::command]
pub async fn end_stage(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::end_stage(&state).await
}

#[tauri::command]
pub async fn get_stage_state(state: State<'_, Arc<AppState>>) -> CmdResult<Option<StageState>> {
    api::get_stage_state(&state).await
}

#[tauri::command]
pub async fn stage_promote_speaker(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<()> {
    api::stage_promote_speaker(&state, pubkey).await
}

#[tauri::command]
pub async fn stage_demote_speaker(
    state: State<'_, Arc<AppState>>,
    pubkey: String,
) -> CmdResult<()> {
    api::stage_demote_speaker(&state, pubkey).await
}

#[tauri::command]
pub async fn stage_kick(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<()> {
    api::stage_kick(&state, pubkey).await
}

#[tauri::command]
pub async fn stage_ban(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<()> {
    api::stage_ban(&state, pubkey).await
}

#[tauri::command]
pub async fn stage_mute_speaker(state: State<'_, Arc<AppState>>, pubkey: String) -> CmdResult<()> {
    api::stage_mute_speaker(&state, pubkey).await
}

#[tauri::command]
pub async fn stage_toggle_mute(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    api::stage_toggle_mute(&state).await
}

#[tauri::command]
pub async fn stage_raise_hand(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::stage_raise_hand(&state).await
}

#[tauri::command]
pub async fn stage_lower_hand(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::stage_lower_hand(&state).await
}

#[tauri::command]
pub async fn stage_send_reaction(state: State<'_, Arc<AppState>>, emoji: String) -> CmdResult<()> {
    api::stage_send_reaction(&state, emoji).await
}

#[tauri::command]
pub async fn stage_send_chat(state: State<'_, Arc<AppState>>, text: String) -> CmdResult<()> {
    api::stage_send_chat(&state, text).await
}

#[tauri::command]
pub async fn stage_volunteer_relay(
    state: State<'_, Arc<AppState>>,
    capacity: u32,
) -> CmdResult<()> {
    api::stage_volunteer_relay(&state, capacity).await
}
