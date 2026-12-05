use proscenium_core::AppState;
use proscenium_core::api::{self, AudioDevice};
use proscenium_core::error::CmdResult;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn wipe_all_data(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::wipe_all_data(&state).await
}

#[tauri::command]
pub async fn get_terms_accepted(state: State<'_, Arc<AppState>>) -> CmdResult<Option<String>> {
    api::get_terms_accepted(&state).await
}

#[tauri::command]
pub async fn accept_terms(state: State<'_, Arc<AppState>>, version: String) -> CmdResult<()> {
    api::accept_terms(&state, version).await
}

#[tauri::command]
pub async fn get_mdns_discovery(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    api::get_mdns_discovery(&state).await
}

#[tauri::command]
pub async fn set_mdns_discovery(state: State<'_, Arc<AppState>>, enabled: bool) -> CmdResult<()> {
    api::set_mdns_discovery(&state, enabled).await
}

#[tauri::command]
pub async fn get_dht_discovery(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    api::get_dht_discovery(&state).await
}

#[tauri::command]
pub async fn set_dht_discovery(state: State<'_, Arc<AppState>>, enabled: bool) -> CmdResult<()> {
    api::set_dht_discovery(&state, enabled).await
}

#[tauri::command]
pub async fn get_share_follows(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    api::get_share_follows(&state).await
}

#[tauri::command]
pub async fn set_share_follows(state: State<'_, Arc<AppState>>, enabled: bool) -> CmdResult<()> {
    api::set_share_follows(&state, enabled).await
}

#[tauri::command]
pub async fn get_share_followers(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    api::get_share_followers(&state).await
}

#[tauri::command]
pub async fn set_share_followers(state: State<'_, Arc<AppState>>, enabled: bool) -> CmdResult<()> {
    api::set_share_followers(&state, enabled).await
}

#[tauri::command]
pub fn list_audio_input_devices() -> Vec<AudioDevice> {
    api::list_audio_input_devices()
}

#[tauri::command]
pub fn list_audio_output_devices() -> Vec<AudioDevice> {
    api::list_audio_output_devices()
}

#[tauri::command]
pub async fn get_audio_input_device(state: State<'_, Arc<AppState>>) -> CmdResult<Option<String>> {
    api::get_audio_input_device(&state).await
}

#[tauri::command]
pub async fn set_audio_input_device(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> CmdResult<()> {
    api::set_audio_input_device(&state, name).await
}

#[tauri::command]
pub async fn get_accent_color(state: State<'_, Arc<AppState>>) -> CmdResult<Option<String>> {
    api::get_accent_color(&state).await
}

#[tauri::command]
pub async fn set_accent_color(state: State<'_, Arc<AppState>>, name: String) -> CmdResult<()> {
    api::set_accent_color(&state, name).await
}

#[tauri::command]
pub async fn get_audio_output_device(state: State<'_, Arc<AppState>>) -> CmdResult<Option<String>> {
    api::get_audio_output_device(&state).await
}

#[tauri::command]
pub async fn set_audio_output_device(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> CmdResult<()> {
    api::set_audio_output_device(&state, name).await
}
