use proscenium_core::AppState;
use proscenium_core::api::{self, CommAudioDevice};
use proscenium_core::error::CmdResult;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn start_call(state: State<'_, Arc<AppState>>, peer_pubkey: String) -> CmdResult<String> {
    api::start_call(&state, peer_pubkey).await
}

#[tauri::command]
pub async fn accept_call(state: State<'_, Arc<AppState>>, call_id: String) -> CmdResult<()> {
    api::accept_call(&state, call_id).await
}

#[tauri::command]
pub async fn reject_call(state: State<'_, Arc<AppState>>, call_id: String) -> CmdResult<()> {
    api::reject_call(&state, call_id).await
}

#[tauri::command]
pub async fn hangup_call(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::hangup_call(&state).await
}

#[tauri::command]
pub async fn toggle_mute_call(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    api::toggle_mute_call(&state).await
}

#[tauri::command]
pub async fn switch_call_input_device(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> CmdResult<()> {
    api::switch_call_input_device(&state, name).await
}

#[tauri::command]
pub async fn switch_call_output_device(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> CmdResult<()> {
    api::switch_call_output_device(&state, name).await
}

#[tauri::command]
pub fn list_android_audio_devices() -> CmdResult<Vec<CommAudioDevice>> {
    api::list_android_audio_devices()
}

#[tauri::command]
pub async fn set_android_audio_device(
    state: State<'_, Arc<AppState>>,
    device_id: i32,
) -> CmdResult<()> {
    api::set_android_audio_device(&state, device_id).await
}
