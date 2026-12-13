//! `GET /media/{hash}`: a picture, a video or a sound of a stored post, or an avatar,
//! from the file the media worker fetched (`crate::media`).

use crate::api::{AppState, internal_error};
use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use protocol::BlobHash;
use tower::ServiceExt;
use tower_http::services::ServeFile;

/// Time a browser may show a file without asking again. Short, so that the media of a
/// removed post is gone from browsers soon.
const CACHE: HeaderValue = HeaderValue::from_static("public, max-age=300");
/// A file opened on its own runs nothing and loads nothing.
const FILE_CSP: HeaderValue = HeaderValue::from_static("default-src 'none'; sandbox");

/// The path of the file of `hash`.
pub fn media_href(hash: &BlobHash) -> String {
    format!("/media/{hash}")
}

/// Serve the file of `hash` with the content type found in its bytes when it was fetched.
/// Responds 404 unless the file is stored and a stored post or the profile of an active
/// registration names it. Ranges are served, which video players ask for.
async fn serve(
    State(state): State<AppState>,
    Path(hash): Path<BlobHash>,
    request: Request,
) -> Result<Response, StatusCode> {
    let files = state.media.as_ref().ok_or(StatusCode::NOT_FOUND)?;
    let mime_type = state
        .storage
        .get_served_media(&hash)
        .await
        .map_err(internal_error)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let mime: mime::Mime = mime_type
        .parse()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut response = ServeFile::new_with_mime(files.path(&hash), &mime)
        .oneshot(request)
        .await
        .map_err(|e| {
            tracing::error!("[media] serving {hash} failed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?
        .into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_SECURITY_POLICY, FILE_CSP);
    if response.status().is_success() {
        response.headers_mut().insert(CACHE_CONTROL, CACHE);
    }
    Ok(response)
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/media/{hash}", get(serve))
}
