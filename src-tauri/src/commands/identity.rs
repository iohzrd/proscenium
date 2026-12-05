use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn get_seed_phrase(state: State<'_, Arc<AppState>>) -> CmdResult<String> {
    api::get_seed_phrase(&state).await
}

#[tauri::command]
pub async fn is_seed_phrase_backed_up(state: State<'_, Arc<AppState>>) -> CmdResult<bool> {
    api::is_seed_phrase_backed_up(&state).await
}

#[tauri::command]
pub async fn mark_seed_phrase_backed_up(state: State<'_, Arc<AppState>>) -> CmdResult<()> {
    api::mark_seed_phrase_backed_up(&state).await
}

#[tauri::command]
pub async fn recover_from_seed_phrase(
    state: State<'_, Arc<AppState>>,
    phrase: String,
) -> CmdResult<()> {
    api::recover_from_seed_phrase(&state, phrase).await
}

#[tauri::command]
pub async fn verify_seed_phrase_words(
    state: State<'_, Arc<AppState>>,
    checks: Vec<(usize, String)>,
) -> CmdResult<bool> {
    api::verify_seed_phrase_words(&state, checks).await
}
