//! The discovery server's HTTP API (`/api/v1/...`): the JSON bodies the server sends and
//! the client reads. Posts and interactions travel as the signed records their authors
//! made, so a client verifies them as it verifies records from a peer.

use crate::ids::{BlobHash, Pubkey};
use crate::types::{Interaction, Post};
use serde::{Deserialize, Serialize};

/// `GET /api/v1/info`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub description: String,
    /// The date (UTC) and short hash of the commit the server was built from, or `dev`.
    pub version: String,
    /// The server's iroh NodeId.
    pub node_id: Pubkey,
    pub registered_users: i64,
    pub total_posts: i64,
    pub uptime_seconds: u64,
    pub registration_open: bool,
    /// Days posts are kept; 0 keeps them without a limit.
    pub retention_days: u64,
}

/// `GET /api/v1/feed` and `GET /api/v1/users/{pubkey}/posts`, newest first.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostsResponse {
    pub posts: Vec<Post>,
}

/// `GET /api/v1/posts/search?q=`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostSearchResponse {
    pub posts: Vec<Post>,
    /// Matching posts on the server, of which `posts` is one page.
    pub total: i64,
    pub query: String,
}

/// `GET /api/v1/posts/{author}/{id}/interactions`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteractionsResponse {
    pub interactions: Vec<Interaction>,
    /// Distinct authors that liked the post.
    pub like_count: i64,
}

/// A hashtag of `GET /api/v1/trending`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrendingHashtag {
    /// The tag without `#`, lowercase.
    pub tag: String,
    pub post_count: i64,
    pub unique_authors: i64,
    pub latest_post_at: i64,
    pub score: f64,
    pub computed_at: i64,
}

/// `GET /api/v1/trending`, highest score first.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrendingResponse {
    pub hashtags: Vec<TrendingHashtag>,
    /// When the list was computed; `None` if it is empty.
    pub computed_at: Option<i64>,
}

/// A registered user, as `GET /api/v1/users`, `/api/v1/users/search` and
/// `/api/v1/users/{pubkey}` list them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerUser {
    pub pubkey: Pubkey,
    pub display_name: Option<String>,
    pub bio: Option<String>,
    pub avatar_hash: Option<BlobHash>,
    pub visibility: String,
    pub registered_at: i64,
    pub post_count: i64,
    pub latest_post_at: Option<i64>,
    /// Transport NodeId of one of the user's devices, if the server holds one.
    pub transport_node_id: Option<Pubkey>,
}

/// `GET /api/v1/users`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserListResponse {
    pub users: Vec<ServerUser>,
    /// Registered users on the server, of which `users` is one page.
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

/// `GET /api/v1/users/search?q=`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserSearchResponse {
    pub users: Vec<ServerUser>,
    pub total: usize,
    pub query: String,
}

/// `GET /api/v1/users/{pubkey}/devices`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevicesResponse {
    pub master_pubkey: Pubkey,
    pub transport_node_ids: Vec<Pubkey>,
}
