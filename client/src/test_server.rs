//! A stand-in discovery server for headless tests: answers each HTTP request on a local
//! port with what a test's routing function returns, as the core's server client tests
//! do with canned responses.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::Runtime;

/// The answer to a request: an HTTP status code and a JSON body.
pub type Reply = (u16, String);

pub struct TestServer {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    _runtime: Runtime,
}

impl TestServer {
    /// Serve `route`, called with each request's method and path (with its query).
    pub fn start(route: impl Fn(&str, &str) -> Reply + Send + Sync + 'static) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("bind a local port");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let route = Arc::new(route);
        runtime.spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (route, seen) = (route.clone(), seen.clone());
                tokio::spawn(async move {
                    let Some((method, path)) = read_request(&mut socket).await else {
                        return;
                    };
                    seen.lock()
                        .expect("requests")
                        .push(format!("{method} {path}"));
                    let (status, body) = route(&method, &path);
                    let reason = match status {
                        200 => "OK",
                        404 => "Not Found",
                        _ => "Error",
                    };
                    let response = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self {
            url,
            requests,
            _runtime: runtime,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// The requests received, as "METHOD /path?query".
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests").clone()
    }
}

/// Read a request's head and body; returns its method and path.
async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<(String, String)> {
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = socket.read(&mut buf).await.ok().filter(|n| *n > 0)?;
        request.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&request[..head_end]).to_string();
    let body_len: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        })
        .unwrap_or(0);
    while request.len() < head_end + body_len {
        let n = socket.read(&mut buf).await.ok().filter(|n| *n > 0)?;
        request.extend_from_slice(&buf[..n]);
    }
    let mut parts = head.split_whitespace();
    Some((parts.next()?.to_string(), parts.next()?.to_string()))
}

/// A server user named `name` (empty for none) with a device `node_id`.
pub fn user(pubkey: &str, name: &str, node_id: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "pubkey": pubkey,
        "display_name": name,
        "bio": format!("{name}'s bio"),
        "avatar_hash": null,
        "visibility": "public",
        "registered_at": 0,
        "post_count": 1,
        "latest_post_at": null,
        "transport_node_id": node_id,
    })
}

/// The server's row of `post`.
pub fn row(post: &proscenium_types::Post) -> proscenium_types::ServerFeedPost {
    proscenium_types::ServerFeedPost {
        id: post.id.clone(),
        author: post.author.clone(),
        content: post.content.clone(),
        timestamp: post.timestamp as i64,
        media_json: None,
        reply_to: None,
        reply_to_author: None,
        quote_of: None,
        quote_of_author: None,
        signature: post.signature.clone(),
        indexed_at: 0,
    }
}

/// A discovery server named `name` that lists `users` (a user search finds the first),
/// has `posts` (a post search finds them all), trends #rust and accepts every
/// registration.
pub fn discovery(
    name: &str,
    users: Vec<serde_json::Value>,
    posts: Vec<proscenium_types::ServerFeedPost>,
) -> TestServer {
    use serde_json::json;
    let name = name.to_string();
    TestServer::start(move |_, path| -> Reply {
        let body = if path.starts_with("/api/v1/info") {
            json!({
                "name": name,
                "description": format!("{name} description"),
                "version": "2026.12.07+46a1b6e",
                "node_id": "",
                "registered_users": users.len(),
                "total_posts": posts.len(),
                "uptime_seconds": 1,
                "registration_open": true,
                "retention_days": 30,
            })
        } else if path.starts_with("/api/v1/users/search") {
            json!({ "users": users[..1], "total": 1, "query": "" })
        } else if path.starts_with("/api/v1/users") {
            json!({ "users": users, "total": users.len() })
        } else if path.starts_with("/api/v1/feed") {
            json!({ "posts": posts })
        } else if path.starts_with("/api/v1/posts/search") {
            json!({ "posts": posts, "total": posts.len(), "query": "" })
        } else if path.starts_with("/api/v1/trending") {
            json!({
                "hashtags": [{ "tag": "rust", "post_count": 3, "computed_at": 0 }],
                "computed_at": null,
            })
        } else if path.starts_with("/api/v1/register") {
            json!({})
        } else {
            return (404, "{}".into());
        };
        (200, body.to_string())
    })
}
