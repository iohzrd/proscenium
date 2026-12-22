//! Tests of the HTTP routes through the router built by `api::build_router`, with
//! in-memory storage and a node bound to 127.0.0.1 without relay or DNS.

use crate::api::{AppState, build_router};
use crate::config::Config;
use crate::ingestion::IngestionManager;
use crate::media::MediaFiles;
use crate::node::Node;
use crate::storage::Storage;
use crate::test_util::{TestUser, attachment, loopback_endpoint};
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use iroh::SecretKey;
use protocol::{REGISTRATION_ACTION_UNREGISTER, Visibility, now_millis};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use tower::Service;

const URL: &str = "https://server.test";
const REGISTER: &str = "/api/v1/register";

struct TestApp {
    router: Router,
    storage: Arc<Storage>,
    /// The media files, in a directory of the test; `None` with `media.enabled = false`.
    media: Option<MediaFiles>,
    data_dir: std::path::PathBuf,
    manager: Arc<IngestionManager>,
    node: Node,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

impl TestApp {
    async fn new(extra_config: &str) -> Self {
        Self::with_server_config("", extra_config).await
    }

    /// `server_config` holds lines of the `[server]` section, `extra_config` further
    /// sections.
    async fn with_server_config(server_config: &str, extra_config: &str) -> Self {
        let config = Config::parse(&format!(
            "[server]\npublic_url = \"{URL}\"\n{server_config}[sync]\nstartup_sync = false\n\
             {extra_config}"
        ))
        .unwrap();
        let storage = Arc::new(Storage::open_in_memory().await.unwrap());
        let node = Node::spawn(loopback_endpoint(SecretKey::from_bytes(&[200u8; 32])).await);
        let manager = IngestionManager::new(&node, storage.clone(), &config);
        let data_dir = crate::test_util::temp_dir("api");
        let media = config
            .media
            .enabled
            .then(|| MediaFiles::open(&data_dir).unwrap());
        let rate_limits = Arc::new(crate::api::RateLimits::new(&config.limits));
        let router = build_router(AppState {
            storage: storage.clone(),
            rate_limits,
            config: Arc::new(config),
            ingestion: manager.clone(),
            media: media.clone(),
            start_time: std::time::Instant::now(),
        });
        Self {
            router,
            storage,
            media,
            data_dir,
            manager,
            node,
        }
    }

    async fn send(&self, request: Request<Body>) -> Reply {
        let response = self.router.clone().call(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
            .await
            .unwrap();
        Reply {
            status,
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send(Request::get(path).body(Body::empty()).unwrap())
            .await
    }

    async fn send_json(&self, method: Method, path: &str, body: &impl Serialize) -> Reply {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(body).unwrap()))
            .unwrap();
        self.send(request).await
    }

    /// Send `body` as JSON over a connection from `peer`, with an `X-Forwarded-For`
    /// header if `forwarded` is given.
    async fn send_json_from(
        &self,
        method: Method,
        path: &str,
        body: &impl Serialize,
        peer: &str,
        forwarded: Option<&str>,
    ) -> Reply {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(forwarded) = forwarded {
            request = request.header("x-forwarded-for", forwarded);
        }
        let mut request = request
            .body(Body::from(serde_json::to_vec(body).unwrap()))
            .unwrap();
        let peer: std::net::SocketAddr = peer.parse().unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(peer));
        self.send(request).await
    }

    /// Send `fields` as the form of a page of this server.
    async fn send_form(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("sec-fetch-site", "same-origin")
            .body(Body::from(body))
            .unwrap();
        self.send(request).await
    }

    async fn shutdown(self) {
        std::fs::remove_dir_all(&self.data_dir).unwrap();
        self.manager.shutdown().await;
        self.node.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registration_lifecycle_over_http() {
    let app = TestApp::new("").await;
    let user = TestUser::new(1);
    let pk = &user.master_pubkey;
    let now = now_millis();

    let request = user.registration(URL, now, Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(reply.json()["pubkey"], pk.to_string());
    assert!(app.manager.has_subscription(pk).await);

    // The same body again is a replay.
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.body);

    // A newer request updates the registration.
    let request = user.registration(URL, now + 1, Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);

    // Requests that name the user as master and are signed by the attacker's key.
    let forger = TestUser::new(2).forging_as(&user);
    let forged = forger.registration(URL, now + 2, Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &forged).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    let unregister = Some(REGISTRATION_ACTION_UNREGISTER);
    let forged = forger.registration(URL, now + 2, Visibility::Public, unregister);
    let reply = app.send_json(Method::DELETE, REGISTER, &forged).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    let forged_profile = forger.profile("Mallory", Visibility::Public, now);
    let forged = forger.profile_update(URL, now + 2, forged_profile);
    let reply = app.send_json(Method::PUT, REGISTER, &forged).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);

    // Profile update signed by the user.
    let profile = user.profile("Alice", Visibility::Public, now);
    let update = user.profile_update(URL, now + 3, profile.clone());
    let reply = app.send_json(Method::PUT, REGISTER, &update).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let reply = app.get(&format!("/api/v1/users/{pk}")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()["display_name"], "Alice");
    assert_eq!(reply.json()["visibility"], "public");

    // The same update again is a replay; one with a changed field fails verification.
    let reply = app.send_json(Method::PUT, REGISTER, &update).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.body);
    let mut altered = user.profile_update(URL, now + 4, profile);
    altered.profile.display_name = "Mallory".to_string();
    let reply = app.send_json(Method::PUT, REGISTER, &altered).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);

    // Device NodeIds of the registered user.
    let reply = app.get(&format!("/api/v1/users/{pk}/devices")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()["transport_node_ids"],
        serde_json::json!([user.transport_node_id])
    );

    // Private visibility: rejected on POST; on PUT the registration is removed.
    let request = user.registration(URL, now + 5, Visibility::Private, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);
    assert_eq!(app.storage.registration_count().await.unwrap(), 1);

    // DELETE without the unregister action, then a valid DELETE.
    let request = user.registration(URL, now + 6, Visibility::Public, None);
    let reply = app.send_json(Method::DELETE, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    let request = user.registration(URL, now + 6, Visibility::Public, unregister);
    let reply = app.send_json(Method::DELETE, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(!app.manager.has_subscription(pk).await);

    for path in [
        format!("/api/v1/users/{pk}"),
        format!("/api/v1/users/{pk}/devices"),
        format!("/user/{pk}"),
    ] {
        assert_eq!(app.get(&path).await.status, StatusCode::NOT_FOUND, "{path}");
    }
    // The same DELETE again is a replay. A new DELETE for the inactive registration
    // succeeds without a change; a profile update for it is a 404.
    let reply = app.send_json(Method::DELETE, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.body);
    let request = user.registration(URL, now + 7, Visibility::Public, unregister);
    let reply = app.send_json(Method::DELETE, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.json()["message"], "not registered");
    let profile = user.profile("Alice", Visibility::Public, now);
    let update = user.profile_update(URL, now + 8, profile);
    let reply = app.send_json(Method::PUT, REGISTER, &update).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.body);

    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_profile_update_removes_registration() {
    let app = TestApp::new("").await;
    let user = TestUser::new(1);
    let now = now_millis();
    let request = user.registration(URL, now, Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);

    let profile = user.profile("Alice", Visibility::Private, now);
    let update = user.profile_update(URL, now + 1, profile);
    let reply = app.send_json(Method::PUT, REGISTER, &update).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);
    assert_eq!(app.storage.registration_count().await.unwrap(), 0);
    assert!(!app.manager.has_subscription(&user.master_pubkey).await);

    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registration_limits_over_http() {
    let app = TestApp::new("[limits]\nmax_registered_users = 1\n").await;
    let now = now_millis();
    let first = TestUser::new(1);
    let second = TestUser::new(2);

    let request = first.registration(URL, now, Visibility::Listed, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    // A listed registration has no gossip task.
    assert!(!app.manager.has_subscription(&first.master_pubkey).await);

    let request = second.registration(URL, now, Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);

    // A body above the size limit, and a body that is not a registration request.
    let request = Request::post(REGISTER)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(vec![b' '; 64 * 1024]))
        .unwrap();
    assert_eq!(
        app.send(request).await.status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let reply = app
        .send_json(Method::POST, REGISTER, &serde_json::json!({"a": 1}))
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);

    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_routes_validate_input_and_filter_by_visibility() {
    let app = TestApp::new("").await;
    let user = TestUser::new(1);
    let pk = &user.master_pubkey;
    let now = now_millis();
    let request = user.registration(URL, now, Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);

    let post = user.post(
        "hello #rust <b>world</b> https://example.com/a#b",
        now - 1_000,
    );
    let other = user.post("second post", now - 2_000);
    app.storage
        .insert_posts(pk, &[post.clone(), other], 100)
        .await
        .unwrap();
    app.storage
        .insert_interactions(pk, &[user.like(&post, 1, now)])
        .await
        .unwrap();

    // `limit` is clamped to at least 1 and at most the route maximum.
    let reply = app.get("/api/v1/feed?limit=-1").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()["posts"].as_array().unwrap().len(), 1);
    let reply = app.get("/api/v1/feed?limit=1000000").await;
    assert_eq!(reply.json()["posts"].as_array().unwrap().len(), 2);
    let reply = app.get("/api/v1/users?limit=-5&offset=-5").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()["limit"], 1);
    assert_eq!(reply.json()["offset"], 0);
    assert_eq!(reply.json()["total"], 1);
    let reply = app.get(&format!("/api/v1/users/{pk}/posts?limit=-1")).await;
    assert_eq!(reply.json()["posts"].as_array().unwrap().len(), 1);
    let reply = app.get("/api/v1/trending?limit=-1").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(app.get("/users?offset=-10").await.status, StatusCode::OK);
    assert_eq!(
        app.get("/api/v1/feed?authors=x").await.status,
        StatusCode::BAD_REQUEST
    );
    let reply = app.get(&format!("/api/v1/feed?authors={pk}")).await;
    assert_eq!(reply.json()["posts"].as_array().unwrap().len(), 2);

    // Search: input with FTS5 syntax characters is a phrase query; input without a
    // term is rejected with 400.
    for (query, expected) in [("rust", 1), ("%23rust", 1), ("c%2B%2B", 0), ("%22hello", 1)] {
        let reply = app.get(&format!("/api/v1/posts/search?q={query}")).await;
        assert_eq!(reply.status, StatusCode::OK, "{query}");
        assert_eq!(reply.json()["total"], expected, "{query}");
    }
    for query in ["", "%23", "%2B%2B", "%22%22"] {
        let reply = app.get(&format!("/api/v1/posts/search?q={query}")).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{query:?}");
    }
    let reply = app
        .get("/api/v1/posts/search?q=rust&limit=-1&offset=-1")
        .await;
    assert_eq!(reply.status, StatusCode::OK);

    // Interactions of a stored post; 404 for a post that is not stored.
    let reply = app
        .get(&format!("/api/v1/posts/{pk}/{}/interactions", post.id))
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()["like_count"], 1);
    let missing = "0".repeat(32);
    let reply = app
        .get(&format!("/api/v1/posts/{pk}/{missing}/interactions"))
        .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    // HTML pages. The hashtag page returns the post; an invalid tag is a 400.
    let page = app.get("/trending?tag=rust").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body.contains("&lt;b&gt;world&lt;/b&gt;"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains(r#"<a href="/trending?tag=rust">#rust</a>"#),
        "{}",
        page.body
    );
    assert!(
        page.body.contains(
            r#"<a href="https://example.com/a#b" target="_blank" rel="noopener noreferrer">"#
        ),
        "{}",
        page.body
    );
    // The word occurs in no hashtag of the other post.
    assert!(!page.body.contains("second post"));
    let page = app.get("/trending?tag=second").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("No posts found with this tag."));
    assert_eq!(
        app.get("/trending?tag=a%20b").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.get("/trending?tag=%22").await.status,
        StatusCode::BAD_REQUEST
    );
    for path in [
        "/".to_string(),
        "/trending".to_string(),
        "/users".to_string(),
        format!("/user/{pk}"),
        format!("/post/{pk}/{}", post.id),
    ] {
        assert_eq!(app.get(&path).await.status, StatusCode::OK, "{path}");
    }
    assert_eq!(
        app.get(&format!("/post/{pk}/{missing}")).await.status,
        StatusCode::NOT_FOUND
    );

    // After the user becomes listed, no route returns the posts.
    let request = user.registration(URL, now + 1, Visibility::Listed, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(!app.manager.has_subscription(pk).await);
    let reply = app.get("/api/v1/feed").await;
    assert!(reply.json()["posts"].as_array().unwrap().is_empty());
    let reply = app.get(&format!("/api/v1/users/{pk}/posts")).await;
    assert!(reply.json()["posts"].as_array().unwrap().is_empty());
    assert_eq!(
        app.get(&format!("/post/{pk}/{}", post.id)).await.status,
        StatusCode::NOT_FOUND
    );
    let reply = app
        .get(&format!("/api/v1/posts/{pk}/{}/interactions", post.id))
        .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let page = app.get(&format!("/user/{pk}")).await;
    assert!(page.body.contains("not publicly visible"));
    // The directory still lists the user and its device NodeId.
    let reply = app.get(&format!("/api/v1/users/{pk}/devices")).await;
    assert_eq!(reply.status, StatusCode::OK);

    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pages_of_posts_continue_after_the_last_post_of_the_page_before() {
    let app = TestApp::new("").await;
    let user = TestUser::new(1);
    let pk = &user.master_pubkey;
    let now = now_millis();
    let request = user.registration(URL, now, Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let timestamp = now - 1_000;
    let posts: Vec<_> = (0..3)
        .map(|i| user.post(&format!("post {i}"), timestamp))
        .collect();
    app.storage.insert_posts(pk, &posts, 100).await.unwrap();
    let mut ids: Vec<String> = posts.iter().map(|p| p.id.to_string()).collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let page_ids = |reply: Reply| -> Vec<String> {
        reply.json()["posts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect()
    };

    for path in [
        "/api/v1/feed".to_string(),
        format!("/api/v1/users/{pk}/posts"),
    ] {
        let first = page_ids(app.get(&format!("{path}?limit=2")).await);
        assert_eq!(first, ids[..2], "{path}");
        let next = app
            .get(&format!(
                "{path}?limit=2&before={timestamp}&before_id={}",
                first[1]
            ))
            .await;
        assert_eq!(page_ids(next), ids[2..], "{path}");
        // `before` alone skips the posts of that timestamp, as it always did.
        let next = app.get(&format!("{path}?limit=2&before={timestamp}")).await;
        assert!(page_ids(next).is_empty(), "{path}");
        let reply = app
            .get(&format!("{path}?before={timestamp}&before_id=x"))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
    }

    // The pages link to the next page after their last post.
    let last = &ids[2];
    let feed = app.get("/").await;
    let link = format!("href=\"/?before={timestamp}&amp;before_id={last}\"");
    assert!(feed.body.contains(&link), "{}", feed.body);
    let profile = app.get(&format!("/user/{pk}")).await;
    let link = format!("href=\"/user/{pk}?before={timestamp}&amp;before_id={last}\"");
    assert!(profile.body.contains(&link), "{}", profile.body);
    let next = app
        .get(&format!("/?before={timestamp}&before_id={}", ids[1]))
        .await;
    assert_eq!(next.status, StatusCode::OK);
    assert!(next.body.contains(&format!("before_id={last}")));
    assert!(!next.body.contains(&ids[0]));

    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn response_headers() {
    let app = TestApp::new("").await;

    // HTML pages carry the content security policy and frame headers.
    let page = app.get("/").await;
    assert_eq!(page.status, StatusCode::OK);
    let csp = page.headers.get(header::CONTENT_SECURITY_POLICY).unwrap();
    assert!(csp.to_str().unwrap().starts_with("default-src 'none'"));
    assert_eq!(page.headers.get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
    assert_eq!(
        page.headers.get(header::REFERRER_POLICY).unwrap(),
        "no-referrer"
    );
    assert_eq!(
        page.headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );

    // Read routes allow any origin.
    let request = Request::get("/api/v1/info")
        .header(header::ORIGIN, "https://other.test")
        .body(Body::empty())
        .unwrap();
    let reply = app.send(request).await;
    assert_eq!(reply.status, StatusCode::OK);
    // scripts/deploy-server.sh looks for this text to confirm that the new binary answers.
    let version = format!("\"version\":\"{}\"", crate::api::VERSION);
    assert!(reply.body.contains(&version), "{}", reply.body);
    assert_eq!(
        reply
            .headers
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "*"
    );
    assert_eq!(
        reply.headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert!(reply.headers.get(header::CONTENT_SECURITY_POLICY).is_none());

    // The registration route answers a preflight without any CORS header, so a browser
    // does not send the cross-origin request.
    let request = Request::builder()
        .method(Method::OPTIONS)
        .uri(REGISTER)
        .header(header::ORIGIN, "https://other.test")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
        .body(Body::empty())
        .unwrap();
    let reply = app.send(request).await;
    assert!(
        reply
            .headers
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
    assert!(
        reply
            .headers
            .get(header::ACCESS_CONTROL_ALLOW_METHODS)
            .is_none()
    );

    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_pages_show_the_documents_and_the_contact() {
    let app = TestApp::new("").await;
    for (path, title) in [
        ("/terms", "Terms of Use"),
        ("/privacy", "Privacy Policy"),
        ("/child-safety", "Child Safety Standards"),
        ("/data-deletion", "Deleting Your Data"),
    ] {
        let page = app.get(path).await;
        assert_eq!(page.status, StatusCode::OK, "{path}");
        assert!(page.body.contains(&format!("<h1>{title}</h1>")), "{path}");
        assert!(!page.body.contains("[CONTACT EMAIL]"), "{path}");
        assert!(page.headers.get(header::CONTENT_SECURITY_POLICY).is_some());
    }
    // Every page links to the documents and to the report form.
    let home = app.get("/").await;
    for path in [
        "/terms",
        "/privacy",
        "/child-safety",
        "/data-deletion",
        "/report",
    ] {
        assert!(home.body.contains(&format!("href=\"{path}\"")), "{path}");
    }
    app.shutdown().await;

    let app = TestApp::with_server_config("contact = \"operator@server.test\"\n", "").await;
    let page = app.get("/child-safety").await;
    assert!(page.body.contains("operator@server.test"), "{}", page.body);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_report_form_stores_a_report() {
    let app = TestApp::new("").await;
    let user = TestUser::new(1);
    let pk = user.master_pubkey.to_string();
    let now = now_millis();
    let request = user.registration(URL, now, Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let post = user.post("hello", now);
    app.storage
        .insert_posts(&post.author, std::slice::from_ref(&post), 100)
        .await
        .unwrap();
    let post_id = post.id.to_string();

    // The pages carry a preview for where their link is shared, and open in the app.
    let page = app.get(&format!("/post/{pk}/{post_id}")).await;
    for meta in [
        r#"<meta property="og:type" content="article">"#.to_string(),
        r#"<meta property="og:description" content="hello">"#.to_string(),
        format!(r#"<meta property="og:url" content="{URL}/post/{pk}/{post_id}">"#),
        format!(r#"href="proscenium://post/{pk}/{post_id}""#),
    ] {
        assert!(page.body.contains(&meta), "{meta}\n{}", page.body);
    }
    let page = app.get(&format!("/user/{pk}")).await;
    let device = user.transport_node_id.to_string();
    for meta in [
        r#"<meta property="og:type" content="profile">"#.to_string(),
        format!(r#"<meta property="og:url" content="{URL}/user/{pk}">"#),
        format!(r#"href="proscenium://profile/{pk}?transport={device}""#),
    ] {
        assert!(page.body.contains(&meta), "{meta}\n{}", page.body);
    }
    // Other pages carry none.
    assert!(!app.get("/").await.body.contains("og:"));

    // The post and the profile link to the form, which arrives filled in.
    let link = format!("/report?user={pk}&amp;post={post_id}");
    let page = app.get(&format!("/post/{pk}/{post_id}")).await;
    assert!(page.body.contains(&link), "{}", page.body);
    let page = app.get(&format!("/user/{pk}")).await;
    assert!(page.body.contains(&format!("href=\"/report?user={pk}\"")));
    let form = app.get(&format!("/report?user={pk}&post={post_id}")).await;
    assert_eq!(form.status, StatusCode::OK);
    assert!(
        form.body.contains(&format!("value=\"{pk}\"")),
        "{}",
        form.body
    );
    assert!(form.body.contains(&format!("value=\"{post_id}\"")));
    assert!(form.body.contains("value=\"child-safety\""));
    let csp = form.headers.get(header::CONTENT_SECURITY_POLICY).unwrap();
    assert!(csp.to_str().unwrap().contains("form-action 'self'"));

    // A form with a mistake comes back with what is wrong and what was typed.
    let fields = [
        ("user", pk.as_str()),
        ("post", post_id.as_str()),
        ("reason", ""),
    ];
    let reply = app.send_form("/report", &fields).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply.body.contains("Choose a reason."), "{}", reply.body);
    assert!(reply.body.contains(&format!("value=\"{post_id}\"")));
    let reply = app
        .send_form("/report", &[("user", "nobody"), ("reason", "spam")])
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply.body.contains("public key of the user is not valid"));
    assert!(app.storage.list_reports(true).await.unwrap().is_empty());
    // The form asks for no text and no address.
    assert!(!form.body.contains("<textarea"));
    assert!(!form.body.contains("name=\"contact\""));

    // A form filled in by a program, and one sent by another site's page, store nothing.
    let fields = [
        ("user", pk.as_str()),
        ("reason", "spam"),
        ("website", "https://spam.test"),
    ];
    let reply = app.send_form("/report", &fields).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let request = Request::post("/report")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("sec-fetch-site", "cross-site")
        .body(Body::from(format!("user={pk}&reason=spam")))
        .unwrap();
    assert_eq!(app.send(request).await.status, StatusCode::FORBIDDEN);
    assert!(app.storage.list_reports(true).await.unwrap().is_empty());

    let fields = [
        ("user", pk.as_str()),
        ("post", post_id.as_str()),
        ("reason", "harassment"),
    ];
    let reply = app.send_form("/report", &fields).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(reply.headers.get(header::LOCATION).unwrap(), "/report/sent");
    let sent = app.get("/report/sent").await;
    assert_eq!(sent.status, StatusCode::OK);
    assert!(sent.body.contains("Report received"));

    let reports = app.storage.list_reports(false).await.unwrap();
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(report.target_pubkey, user.master_pubkey);
    assert_eq!(report.target_post_id.as_ref(), Some(&post.id));
    assert_eq!(report.reason, "harassment");
    assert_eq!(report.source, "web");

    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reports_api_stores_reports_up_to_the_hourly_limit_except_duplicates() {
    let app = TestApp::new("[limits]\nmax_reports_per_hour = 2\n").await;
    let target = TestUser::new(1).master_pubkey;
    const REPORTS: &str = "/api/v1/reports";

    // A report of a user the server does not know is answered as received and not stored,
    // through the API and the form.
    let report = serde_json::json!({ "target": target, "reason": "spam" });
    let reply = app.send_json(Method::POST, REPORTS, &report).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let pk = target.to_string();
    let reply = app
        .send_form("/report", &[("user", pk.as_str()), ("reason", "spam")])
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert!(app.storage.list_reports(true).await.unwrap().is_empty());
    let request = TestUser::new(1).registration(URL, now_millis(), Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);

    let report = serde_json::json!({ "target": target, "reason": "spam" });
    let reply = app.send_json(Method::POST, REPORTS, &report).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert!(
        reply
            .headers
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );

    let unknown = serde_json::json!({ "target": target, "reason": "boring" });
    let reply = app.send_json(Method::POST, REPORTS, &unknown).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let huge = serde_json::json!({
        "target": target,
        "reason": "spam",
        "details": "x".repeat(32 * 1024),
    });
    let reply = app.send_json(Method::POST, REPORTS, &huge).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);

    // The same report again is answered as received and not stored again.
    let reply = app.send_json(Method::POST, REPORTS, &report).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let other = serde_json::json!({ "target": target, "reason": "scam" });
    let reply = app.send_json(Method::POST, REPORTS, &other).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let third = serde_json::json!({ "target": target, "reason": "hate" });
    let reply = app.send_json(Method::POST, REPORTS, &third).await;
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        reply.body
    );
    // The form answers the same way and keeps what was filled in.
    let pk = target.to_string();
    let fields = [("user", pk.as_str()), ("reason", "harassment")];
    let reply = app.send_form("/report", &fields).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(reply.body.contains("Too many reports"), "{}", reply.body);
    assert!(reply.body.contains(&format!("value=\"{pk}\"")));
    // A report about the safety of children is stored past the hourly limit.
    let child = serde_json::json!({ "target": target, "reason": "child-safety" });
    let reply = app.send_json(Method::POST, REPORTS, &child).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);

    let reports = app.storage.list_reports(false).await.unwrap();
    let reasons: Vec<&str> = reports.iter().map(|r| r.reason.as_str()).collect();
    assert_eq!(reasons, ["spam", "scam", "child-safety"]);
    assert!(reports.iter().all(|r| r.source == "api"));

    // A removed user is refused at registration.
    let user = TestUser::new(1);
    app.storage.ban_user(&user.master_pubkey, "").await.unwrap();
    let request = user.registration(URL, now_millis(), Visibility::Public, None);
    let reply = app.send_json(Method::POST, REGISTER, &request).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);

    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pages_show_fetched_media_and_threads() {
    use protocol::BlobHash;

    let app = TestApp::new("").await;
    let (alice, bob) = (TestUser::new(1), TestUser::new(2));
    let now = now_millis();
    for user in [&alice, &bob] {
        let request = user.registration(URL, now, Visibility::Public, None);
        let reply = app.send_json(Method::POST, REGISTER, &request).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    }
    let hash = |seed: u8| BlobHash::from([seed; 32]);
    let mut profile = alice.profile("Alice", Visibility::Public, now);
    profile.avatar_hash = Some(hash(30));
    protocol::sign_profile(&mut profile, &alice.master_pubkey, &alice.key);
    let update = alice.profile_update(URL, now + 1, profile);
    let reply = app.send_json(Method::PUT, REGISTER, &update).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);

    let post = alice.post_with_media(
        "look",
        now,
        vec![
            attachment(10, "cat.png", false),
            attachment(20, "clip.mp4", true),
            attachment(40, "notes.pdf", false),
        ],
    );
    let answer = bob.post_with("nice one", now + 1, Some(&post), None);
    let quote = bob.post_with("see this", now + 2, None, Some(&post));
    let (a, b) = (&alice.master_pubkey, &bob.master_pubkey);
    app.storage
        .insert_posts(a, std::slice::from_ref(&post), 100)
        .await
        .unwrap();
    app.storage
        .insert_posts(b, &[answer.clone(), quote.clone()], 100)
        .await
        .unwrap();
    let post_path = format!("/post/{a}/{}", post.id);

    // Before anything is fetched the page names the files and shows no picture.
    let page = app.get(&post_path).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("cat.png") && page.body.contains("1.2 KB"));
    assert!(!page.body.contains("<img") && !page.body.contains("<video"));
    assert!(!page.body.contains("og:image"));
    assert_eq!(
        app.get(&format!("/media/{}", hash(10))).await.status,
        StatusCode::NOT_FOUND
    );

    // What the media worker does once it has a file.
    let files = app.media.as_ref().unwrap();
    app.storage.queue_named_media().await.unwrap();
    for (seed, mime_type, bytes) in [
        (10, "image/png", "the picture's bytes"),
        (20, "video/mp4", "the video's bytes"),
        (21, "image/jpeg", "the poster's bytes"),
        (30, "image/jpeg", "the avatar's bytes"),
    ] {
        files.write(&hash(seed), bytes.as_bytes()).await.unwrap();
        let size = bytes.len() as u64;
        assert!(
            app.storage
                .mark_media_stored(&hash(seed), mime_type, size)
                .await
                .unwrap()
        );
    }

    let page = app.get(&post_path).await;
    for part in [
        format!(
            r#"<img src="/media/{}" alt="cat.png" loading="lazy">"#,
            hash(10)
        ),
        format!(
            r#"<video controls playsinline src="/media/{}" poster="/media/{}" preload="none">"#,
            hash(20),
            hash(21)
        ),
        // The avatar, on the post and on the post page's preview only as a fallback.
        format!(r#"<img src="/media/{}" alt="" loading="lazy">"#, hash(30)),
        format!(
            r#"<meta property="og:image" content="{URL}/media/{}">"#,
            hash(10)
        ),
        r#"<meta name="twitter:card" content="summary_large_image">"#.to_string(),
        // The file that is no picture, video or sound stays a name.
        r#"<span class="file-name">notes.pdf</span>"#.to_string(),
        "1 reply".to_string(),
        "nice one".to_string(),
    ] {
        assert!(page.body.contains(&part), "{part}\n{}", page.body);
    }
    let csp = page.headers.get(header::CONTENT_SECURITY_POLICY).unwrap();
    let csp = csp.to_str().unwrap();
    assert!(csp.contains("img-src 'self'") && csp.contains("media-src 'self'"));

    // A reply is shown under the post it answers, a quote with the quoted post inside.
    let page = app.get(&format!("/post/{b}/{}", answer.id)).await;
    assert!(page.body.contains("thread-parent"), "{}", page.body);
    assert!(page.body.contains("Replying to") && page.body.contains("look"));
    let page = app.get(&format!("/post/{b}/{}", quote.id)).await;
    assert!(page.body.contains(r#"<article class="post quoted">"#));
    assert!(page.body.contains("look") && page.body.contains("see this"));
    // The feed shows them too.
    let feed = app.get("/").await;
    assert!(feed.body.contains(r#"<article class="post quoted">"#));
    assert!(feed.body.contains(&format!("/media/{}", hash(10))));

    // The profile and the user list show the avatar; the profile's preview carries it.
    let page = app.get(&format!("/user/{a}")).await;
    let avatar = format!(
        r#"<meta property="og:image" content="{URL}/media/{}">"#,
        hash(30)
    );
    assert!(page.body.contains(&avatar), "{}", page.body);
    assert!(
        page.body
            .contains(r#"<meta name="twitter:card" content="summary">"#)
    );
    let page = app.get("/users").await;
    assert!(
        page.body.contains(&format!("/media/{}", hash(30))),
        "{}",
        page.body
    );

    // The file is served with the type recorded for it, whole or a range of it.
    let media_path = format!("/media/{}", hash(10));
    let file = app.get(&media_path).await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.body, "the picture's bytes");
    assert_eq!(file.headers.get(header::CONTENT_TYPE).unwrap(), "image/png");
    assert_eq!(
        file.headers.get(header::CONTENT_SECURITY_POLICY).unwrap(),
        "default-src 'none'; sandbox"
    );
    assert_eq!(
        file.headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(
        file.headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=300"
    );
    let request = Request::get(&media_path)
        .header(header::RANGE, "bytes=4-10")
        .body(Body::empty())
        .unwrap();
    let part = app.send(request).await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.body, "picture");

    assert_eq!(
        app.get(&format!("/media/{}", hash(40))).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get("/media/nothing").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.get(&format!("/media/{}/../x", hash(10))).await.status,
        StatusCode::NOT_FOUND
    );

    // A removed post takes its media off the server at once.
    assert!(app.storage.remove_post(a, &post.id).await.unwrap().deleted);
    assert_eq!(app.get(&media_path).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get(&post_path).await.status, StatusCode::NOT_FOUND);
    // The avatar is still named by the profile.
    let avatar_path = format!("/media/{}", hash(30));
    assert_eq!(app.get(&avatar_path).await.status, StatusCode::OK);
    app.storage.ban_user(a, "").await.unwrap();
    assert_eq!(app.get(&avatar_path).await.status, StatusCode::NOT_FOUND);

    app.shutdown().await;

    // A server that fetches no media serves none and shows none.
    let app = TestApp::new("[media]\nenabled = false\n").await;
    let request = alice.registration(URL, now, Visibility::Public, None);
    app.send_json(Method::POST, REGISTER, &request).await;
    app.storage
        .insert_posts(a, std::slice::from_ref(&post), 100)
        .await
        .unwrap();
    app.storage.queue_named_media().await.unwrap();
    app.storage
        .mark_media_stored(&hash(10), "image/png", 1)
        .await
        .unwrap();
    let page = app.get(&post_path).await;
    assert!(page.body.contains("cat.png") && !page.body.contains("<img"));
    assert_eq!(app.get(&media_path).await.status, StatusCode::NOT_FOUND);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registration_and_reports_are_limited_per_client_address() {
    let app = TestApp::new(
        "[limits]\nregister_requests_per_address_per_hour = 4\n\
         registrations_per_address_per_day = 2\nreports_per_address_per_hour = 1\n",
    )
    .await;
    let now = now_millis();
    let users: Vec<TestUser> = (1..=6).map(TestUser::new).collect();
    let register =
        |user: &TestUser, timestamp| user.registration(URL, timestamp, Visibility::Public, None);
    const A: &str = "198.51.100.1:5000";
    const B: &str = "198.51.100.2:5000";
    const PROXY: &str = "127.0.0.1:40000";

    // Two new registrations a day from one address; a third is refused, an update of an
    // active one is not.
    for user in &users[..2] {
        let reply = app
            .send_json_from(Method::POST, REGISTER, &register(user, now), A, None)
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    }
    let reply = app
        .send_json_from(Method::POST, REGISTER, &register(&users[2], now), A, None)
        .await;
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        reply.body
    );
    let reply = app
        .send_json_from(
            Method::POST,
            REGISTER,
            &register(&users[0], now + 1),
            A,
            None,
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    // Four requests an hour from one address, of any kind.
    let reply = app
        .send_json_from(
            Method::POST,
            REGISTER,
            &register(&users[0], now + 2),
            A,
            None,
        )
        .await;
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        reply.body
    );
    assert!(
        reply.json()["message"]
            .as_str()
            .unwrap()
            .contains("too many requests")
    );

    // Another address has its own limits.
    let reply = app
        .send_json_from(Method::POST, REGISTER, &register(&users[2], now), B, None)
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);

    // Through the proxy on the same host the address it names is counted.
    let reply = app
        .send_json_from(
            Method::POST,
            REGISTER,
            &register(&users[3], now),
            PROXY,
            Some("198.51.100.1"),
        )
        .await;
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        reply.body
    );
    let reply = app
        .send_json_from(
            Method::POST,
            REGISTER,
            &register(&users[3], now),
            PROXY,
            Some("198.51.100.1, 198.51.100.3"),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    // A client that is not a trusted proxy cannot name another address.
    let reply = app
        .send_json_from(
            Method::POST,
            REGISTER,
            &register(&users[4], now),
            A,
            Some("198.51.100.4"),
        )
        .await;
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        reply.body
    );
    assert!(
        !app.storage
            .is_registered(&users[4].master_pubkey)
            .await
            .unwrap()
    );

    // One report an hour from one address, through the API or the form.
    let target = users[0].master_pubkey.to_string();
    let report = serde_json::json!({ "target": target, "reason": "spam" });
    const REPORTS: &str = "/api/v1/reports";
    let reply = app
        .send_json_from(Method::POST, REPORTS, &report, A, None)
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let reply = app
        .send_json_from(Method::POST, REPORTS, &report, A, None)
        .await;
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        reply.body
    );
    let other = serde_json::json!({ "target": target, "reason": "scam" });
    let reply = app
        .send_json_from(Method::POST, REPORTS, &other, B, None)
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(app.storage.list_reports(false).await.unwrap().len(), 2);

    app.shutdown().await;
}
