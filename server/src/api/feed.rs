use super::{AppState, clamp_limit, internal_error};
use crate::storage::PageStart;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use protocol::{Id, PostsResponse, Pubkey};
use serde::Deserialize;

/// Maximum number of pubkeys in the `authors` query parameter.
const MAX_FEED_AUTHORS: usize = 100;

#[derive(Deserialize)]
struct FeedParams {
    limit: Option<i64>,
    /// Posts older than this timestamp, or with `before_id` too, older than the post with
    /// this timestamp and id (the last post of the page before).
    before: Option<i64>,
    before_id: Option<Id>,
    authors: Option<String>,
}

/// Split a comma-separated `authors` parameter. `None` if an entry is not a public key
/// or there are more than `MAX_FEED_AUTHORS` entries.
fn parse_authors(authors: &str) -> Option<Vec<Pubkey>> {
    let authors = authors
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::parse)
        .collect::<Result<Vec<Pubkey>, _>>()
        .ok()?;
    (authors.len() <= MAX_FEED_AUTHORS).then_some(authors)
}

async fn get_feed(
    State(state): State<AppState>,
    Query(params): Query<FeedParams>,
) -> Result<Json<PostsResponse>, StatusCode> {
    let limit = clamp_limit(params.limit, 50, 200);
    let authors = match params.authors.as_deref() {
        Some(authors) => Some(parse_authors(authors).ok_or(StatusCode::BAD_REQUEST)?),
        None => None,
    };

    let before = PageStart::from_params(params.before, params.before_id);
    let posts = state
        .storage
        .get_feed(limit, before.as_ref(), authors.as_deref())
        .await
        .map_err(internal_error)?;

    Ok(Json(PostsResponse { posts }))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/feed", get(get_feed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authors_parameter_is_validated_and_bounded() {
        let key = Pubkey::from(iroh::SecretKey::from_bytes(&[3u8; 32]).public());
        assert_eq!(
            parse_authors(&format!("{key}, {key},")),
            Some(vec![key.clone(), key.clone()])
        );
        assert_eq!(parse_authors(""), Some(vec![]));
        assert_eq!(parse_authors("not-a-key"), None);
        let many = vec![key.to_string(); MAX_FEED_AUTHORS + 1].join(",");
        assert_eq!(parse_authors(&many), None);
    }
}
