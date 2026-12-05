use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::{
    PostSearchResponse, ServerEntry, ServerFeedResponse, ServerInfo, TrendingResponse,
    UserSearchResponse,
};
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn add_server(state: State<'_, Arc<AppState>>, url: String) -> CmdResult<ServerEntry> {
    api::add_server(&state, url).await
}

#[tauri::command]
pub async fn remove_server(state: State<'_, Arc<AppState>>, url: String) -> CmdResult<()> {
    api::remove_server(&state, url).await
}

#[tauri::command]
pub async fn list_servers(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<ServerEntry>> {
    api::list_servers(&state).await
}

#[tauri::command]
pub async fn refresh_server_info(
    state: State<'_, Arc<AppState>>,
    url: String,
) -> CmdResult<ServerInfo> {
    api::refresh_server_info(&state, url).await
}

#[tauri::command]
pub async fn register_with_server(
    state: State<'_, Arc<AppState>>,
    url: String,
    visibility: String,
) -> CmdResult<()> {
    api::register_with_server(&state, url, visibility).await
}

#[tauri::command]
pub async fn unregister_from_server(state: State<'_, Arc<AppState>>, url: String) -> CmdResult<()> {
    api::unregister_from_server(&state, url).await
}

#[tauri::command]
pub async fn server_get_feed(
    state: State<'_, Arc<AppState>>,
    url: String,
    limit: Option<i64>,
    before: Option<i64>,
) -> CmdResult<ServerFeedResponse> {
    api::server_get_feed(&state, url, limit, before).await
}

#[tauri::command]
pub async fn server_get_trending(
    state: State<'_, Arc<AppState>>,
    url: String,
    limit: Option<i64>,
) -> CmdResult<TrendingResponse> {
    api::server_get_trending(&state, url, limit).await
}

#[tauri::command]
pub async fn server_search_users(
    state: State<'_, Arc<AppState>>,
    url: String,
    query: String,
    limit: Option<i64>,
) -> CmdResult<UserSearchResponse> {
    api::server_search_users(&state, url, query, limit).await
}

#[tauri::command]
pub async fn server_search_posts(
    state: State<'_, Arc<AppState>>,
    url: String,
    query: String,
    limit: Option<i64>,
    offset: Option<i64>,
) -> CmdResult<PostSearchResponse> {
    api::server_search_posts(&state, url, query, limit, offset).await
}

#[tauri::command]
pub async fn server_list_users(
    state: State<'_, Arc<AppState>>,
    url: String,
    limit: Option<i64>,
    offset: Option<i64>,
) -> CmdResult<UserSearchResponse> {
    api::server_list_users(&state, url, limit, offset).await
}

#[tauri::command]
pub async fn sync_profile_to_server(state: State<'_, Arc<AppState>>, url: String) -> CmdResult<()> {
    api::sync_profile_to_server(&state, url).await
}
