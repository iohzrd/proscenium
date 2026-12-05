use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::{DeviceEntry, LinkQrPayload};
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn start_device_link(state: State<'_, Arc<AppState>>) -> CmdResult<LinkQrPayload> {
    api::start_device_link(&state).await
}

#[tauri::command]
pub async fn cancel_device_link(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::cancel_device_link(&state).await
}

#[tauri::command]
pub async fn link_with_device(
    state: State<'_, Arc<AppState>>,
    qr_payload: LinkQrPayload,
) -> CmdResult<()> {
    api::link_with_device(&state, qr_payload).await
}

#[tauri::command]
pub async fn get_linked_devices(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<DeviceEntry>> {
    api::get_linked_devices(&state).await
}

#[tauri::command]
pub async fn remove_linked_device(
    state: State<'_, Arc<AppState>>,
    node_id: String,
) -> CmdResult<()> {
    api::remove_linked_device(&state, node_id).await
}

#[tauri::command]
pub async fn take_device_removed_notice(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    api::take_device_removed_notice(&state).await
}

#[tauri::command]
pub async fn force_device_sync(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::force_device_sync(&state).await
}
