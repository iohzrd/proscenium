use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::Notification;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn get_notifications(
    state: State<'_, Arc<AppState>>,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<String>,
) -> CmdResult<Vec<Notification>> {
    api::get_notifications(&state, limit, before, before_id).await
}

#[tauri::command]
pub async fn get_unread_notification_count(state: State<'_, Arc<AppState>>) -> CmdResult<u32> {
    api::get_unread_notification_count(&state).await
}

#[tauri::command]
pub async fn mark_notifications_read(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::mark_notifications_read(&state).await
}
