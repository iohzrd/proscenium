use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::{ConversationMeta, MediaAttachment, StoredMessage};
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn send_dm(
    state: State<'_, Arc<AppState>>,
    to: String,
    content: String,
    media: Option<Vec<MediaAttachment>>,
    reply_to: Option<String>,
) -> CmdResult<StoredMessage> {
    api::send_dm(&state, to, content, media, reply_to).await
}

#[tauri::command]
pub async fn get_conversations(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<Vec<ConversationMeta>> {
    api::get_conversations(&state).await
}

#[tauri::command]
pub async fn get_dm_messages(
    state: State<'_, Arc<AppState>>,
    peer_pubkey: String,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<String>,
) -> CmdResult<Vec<StoredMessage>> {
    api::get_dm_messages(&state, peer_pubkey, limit, before, before_id).await
}

#[tauri::command]
pub async fn mark_dm_read(state: State<'_, Arc<AppState>>, peer_pubkey: String) -> CmdResult<()> {
    api::mark_dm_read(&state, peer_pubkey).await
}

#[tauri::command]
pub async fn delete_dm_message(
    state: State<'_, Arc<AppState>>,
    message_id: String,
) -> CmdResult<()> {
    api::delete_dm_message(&state, message_id).await
}

#[tauri::command]
pub async fn get_unread_dm_count(state: State<'_, Arc<AppState>>) -> CmdResult<u32> {
    api::get_unread_dm_count(&state).await
}

#[tauri::command]
pub async fn send_dm_signal(
    state: State<'_, Arc<AppState>>,
    to: String,
    signal_type: String,
    message_id: Option<String>,
) -> CmdResult<()> {
    api::send_dm_signal(&state, to, signal_type, message_id).await
}

#[tauri::command]
pub async fn flush_dm_outbox(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::flush_dm_outbox(&state).await
}
