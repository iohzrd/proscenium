use super::AppState;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

/// The version `/api/v1/info` reports: the date (UTC) and short hash of the commit the
/// binary was built from, as `scripts/server-version.sh` prints it, or `dev` for a build
/// without `PROSCENIUM_SERVER_VERSION`.
pub(crate) const VERSION: &str = match option_env!("PROSCENIUM_SERVER_VERSION") {
    Some(version) => version,
    None => "dev",
};

#[derive(Serialize)]
struct ServerInfo {
    name: String,
    description: String,
    version: String,
    node_id: String,
    registered_users: i64,
    total_posts: i64,
    uptime_seconds: u64,
    registration_open: bool,
    retention_days: u64,
}

async fn info(State(state): State<AppState>) -> Json<ServerInfo> {
    let registered_users = state.storage.registration_count().await.unwrap_or(0);
    let total_posts = state.storage.total_post_count().await.unwrap_or(0);
    let uptime = state.start_time.elapsed().as_secs();

    Json(ServerInfo {
        name: state.config.server.name.clone(),
        description: state.config.server.description.clone(),
        version: VERSION.to_string(),
        node_id: state.ingestion.node_id(),
        registered_users,
        total_posts,
        uptime_seconds: uptime,
        registration_open: state.config.server.registration_open,
        retention_days: state.config.limits.retention_days,
    })
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/info", get(info))
}
