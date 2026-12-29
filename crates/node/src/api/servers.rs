use crate::error::CmdResult;
use crate::preferences::LINK_SERVER;
use crate::state::AppState;
use crate::storage::Storage;
use crate::types::ServerEntry;
use protocol::{
    Id, Post, PostSearchResponse, PostsResponse, ProfileUpdateRequest, Pubkey,
    REGISTRATION_ACTION_UNREGISTER, RegistrationPayload, RegistrationRequest, ReportReason,
    ReportRequest, ServerInfo, ServerUser, TrendingResponse, UserListResponse, UserSearchResponse,
    Visibility, now_millis, sign_profile_update, sign_registration, truncate_chars, validate_post,
    verify_post_signature,
};
use reqwest::Url;
use serde::de::DeserializeOwned;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Largest response body accepted from a discovery server.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// Number of bytes read from the body of a non-success response.
const MAX_ERROR_BODY_BYTES: usize = 4 * 1024;
/// Largest number of characters of a server-supplied error message passed to the frontend.
const MAX_ERROR_MESSAGE_CHARS: usize = 200;
const MAX_SERVER_URL_LEN: usize = 2_048;
const MAX_SERVER_NAME_CHARS: usize = 100;
const MAX_SERVER_DESCRIPTION_CHARS: usize = 500;
const MAX_SERVER_VERSION_CHARS: usize = 32;
const MAX_SEARCH_QUERY_LEN: usize = 256;
/// Largest page sizes the server accepts for posts and for users and hashtags.
const MAX_POST_PAGE: i64 = 200;
const MAX_LIST_PAGE: i64 = 100;

/// Parse a discovery server URL and return its normalized form: scheme, host, port (if not
/// the default) and path as serialized by `Url`, without a trailing slash.
///
/// Returns an error unless the scheme is `http` or `https`. A URL with credentials, a query
/// or a fragment is rejected.
pub(crate) fn normalize_server_url(input: &str) -> CmdResult<String> {
    let input = input.trim();
    if input.len() > MAX_SERVER_URL_LEN {
        return Err("server URL is too long".into());
    }
    let url = Url::parse(input).map_err(|e| format!("invalid server URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("server URL must start with http:// or https://".into());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("server URL has no host".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("server URL must not contain credentials".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("server URL must not contain a query or a fragment".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Normalize `url` and return it if the `servers` table has a row for it.
///
/// Every function that sends a request to an existing server resolves its URL here, so
/// requests go only to servers the user added with `add_server`.
async fn stored_server_url(storage: &Storage, url: &str) -> CmdResult<String> {
    let url = normalize_server_url(url)?;
    if storage.get_server(&url).await?.is_none() {
        return Err(format!("server {url} is not in the server list").into());
    }
    Ok(url)
}

/// Read a response body. Returns an error if it is longer than `limit` bytes.
async fn read_body(mut resp: reqwest::Response, limit: usize) -> CmdResult<Vec<u8>> {
    if resp.content_length().is_some_and(|len| len > limit as u64) {
        return Err("server response is too large".into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if body.len() + chunk.len() > limit {
            return Err("server response is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Replace control characters with spaces, merge runs of whitespace and keep at most
/// `MAX_ERROR_MESSAGE_CHARS` characters.
fn sanitize_message(raw: &str) -> String {
    let printable: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let merged = printable.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&merged, MAX_ERROR_MESSAGE_CHARS).to_string()
}

/// Describe a non-success response: the status code, followed by the sanitized `message`
/// field of a JSON body or the sanitized start of a text body, if there is one.
async fn describe_failure(mut resp: reqwest::Response) -> String {
    let status = resp.status();
    let mut body: Vec<u8> = Vec::new();
    while body.len() < MAX_ERROR_BODY_BYTES {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let room = MAX_ERROR_BODY_BYTES - body.len();
                body.extend(chunk.iter().take(room));
            }
            _ => break,
        }
    }
    let message = match serde_json::from_slice::<serde_json::Value>(&body) {
        Ok(json) => json
            .get("message")
            .and_then(|m| m.as_str())
            .map(sanitize_message)
            .unwrap_or_default(),
        Err(_) => sanitize_message(&String::from_utf8_lossy(&body)),
    };
    if message.is_empty() {
        status.to_string()
    } else {
        format!("{status}: {message}")
    }
}

/// Send a GET request and parse the JSON body. `what` names the request in error strings.
pub(super) async fn get_json<T: DeserializeOwned>(
    http_client: &reqwest::Client,
    url: String,
    what: &str,
) -> CmdResult<T> {
    let resp = http_client.get(url).send().await?;
    if !resp.status().is_success() {
        return Err(format!("{what} failed: {}", resp.status()).into());
    }
    let body = read_body(resp, MAX_RESPONSE_BYTES).await?;
    // The serde error text can quote the body, so it is logged and not returned.
    serde_json::from_slice(&body).map_err(|e| {
        log::warn!("[server] {what}: unparsable response: {e}");
        format!("{what} failed: the server response has an unexpected format").into()
    })
}

/// Truncate the text fields of a server's self-description.
fn bound_server_info(mut info: ServerInfo) -> ServerInfo {
    info.name = truncate_chars(&info.name, MAX_SERVER_NAME_CHARS).to_string();
    info.description = truncate_chars(&info.description, MAX_SERVER_DESCRIPTION_CHARS).to_string();
    info.version = truncate_chars(&info.version, MAX_SERVER_VERSION_CHARS).to_string();
    info
}

/// Request `/api/v1/info` from the server at `url` (already normalized).
async fn fetch_server_info(http_client: &reqwest::Client, url: &str) -> CmdResult<ServerInfo> {
    let info: ServerInfo = get_json(
        http_client,
        format!("{url}/api/v1/info"),
        "server info request",
    )
    .await?;
    Ok(bound_server_info(info))
}

/// Drop users whose `pubkey` repeats an earlier entry.
fn check_server_users(users: Vec<ServerUser>) -> Vec<ServerUser> {
    let mut seen = HashSet::new();
    users
        .into_iter()
        .filter(|user| seen.insert(user.pubkey.clone()))
        .collect()
}

/// Whether a server-supplied post passes `validate_post` (which requires the id to be the
/// hash of the content and author) and its author signed it.
fn is_verified_post(post: &Post) -> bool {
    validate_post(post).is_ok() && verify_post_signature(post).is_ok()
}

/// Check server-supplied posts before they reach the frontend. A post is dropped if
/// `is_verified_post` rejects it or it repeats an earlier id.
fn check_server_posts(posts: Vec<Post>) -> Vec<Post> {
    let mut seen = HashSet::new();
    posts
        .into_iter()
        .filter(|post| is_verified_post(post) && seen.insert(post.id.clone()))
        .collect()
}

/// Add a discovery server. The row is stored only after the server answered
/// `/api/v1/info`. Adding a URL that is already stored replaces its name, description
/// and NodeId.
pub async fn add_server(state: &Arc<AppState>, url: String) -> CmdResult<ServerEntry> {
    let url = normalize_server_url(&url)?;
    let info = fetch_server_info(&state.http_client, &url).await?;
    state
        .storage
        .add_server(&url, &info.name, &info.description, &info.node_id)
        .await?;
    state
        .storage
        .get_server(&url)
        .await?
        .ok_or_else(|| "server not found after adding".to_string().into())
}

/// Delete the server row whose URL equals `url` as given or its normalized form.
pub async fn remove_server(state: &Arc<AppState>, url: String) -> CmdResult<()> {
    state.storage.remove_server(&url).await?;
    if let Ok(normalized) = normalize_server_url(&url)
        && normalized != url
    {
        state.storage.remove_server(&normalized).await?;
    }
    // A server no longer in the list is not the one for links either.
    if get_link_server(state).await?.is_none() {
        state.storage.set_preference(LINK_SERVER, "").await?;
    }
    Ok(())
}

pub async fn list_servers(state: &Arc<AppState>) -> CmdResult<Vec<ServerEntry>> {
    state.storage.get_servers().await
}

/// The URL of the server the user chose for the links they copy, if it is in the server
/// list.
pub async fn get_link_server(state: &Arc<AppState>) -> CmdResult<Option<String>> {
    let Some(url) = state.storage.get_preference(LINK_SERVER).await? else {
        return Ok(None);
    };
    if url.is_empty() || state.storage.get_server(&url).await?.is_none() {
        return Ok(None);
    }
    Ok(Some(url))
}

/// Choose the server `url` of the server list for the links the user copies, or none
/// with `None`: `web_link_to_profile` and `web_link_to_post` then name its pages before
/// those of other servers.
pub async fn set_link_server(state: &Arc<AppState>, url: Option<String>) -> CmdResult<()> {
    let url = match url {
        Some(url) => stored_server_url(&state.storage, &url).await?,
        None => String::new(),
    };
    state.storage.set_preference(LINK_SERVER, &url).await
}

/// The server of the server list that receives the reports the user sends: the one chosen
/// for links (`set_link_server`), or else the first of the list. `None` while the list is
/// empty.
pub async fn report_server(state: &Arc<AppState>) -> CmdResult<Option<ServerEntry>> {
    let mut servers = state.storage.get_servers().await?;
    let chosen = get_link_server(state).await?;
    let position = chosen
        .and_then(|url| servers.iter().position(|server| server.url == url))
        .unwrap_or(0);
    Ok((position < servers.len()).then(|| servers.swap_remove(position)))
}

/// Report the user `target`, or with `post` that post of theirs, to the operator of the
/// discovery server at `url` for `reason`. The report is not signed and names neither
/// this device nor its user; the server sees the address the request comes from. `url`
/// need not be in the server list.
pub async fn send_report(
    state: &Arc<AppState>,
    url: String,
    target: Pubkey,
    post: Option<Id>,
    reason: ReportReason,
) -> CmdResult<()> {
    let url = normalize_server_url(&url)?;
    let request = ReportRequest {
        target,
        post,
        reason,
    };
    let resp = state
        .http_client
        .post(format!("{url}/api/v1/reports"))
        .json(&request)
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(format!(
            "the report was not accepted: {}",
            describe_failure(resp).await
        )
        .into());
    }
    Ok(())
}

/// Most servers asked whether they show a page.
const MAX_SERVERS_ASKED: usize = 3;
/// Time one server has to say whether it shows a page.
const PAGE_CHECK_TIMEOUT: Duration = Duration::from_secs(4);

/// The address of the page of the user `pubkey` on a discovery server that shows it, for
/// sharing with people who may not have the app. `None` if none of the stored servers
/// does: the user is not registered with any of them.
///
/// The server chosen for links (`set_link_server`) comes first, then the others in the
/// order of the list. For the local user the first server they are registered with is
/// named without asking it. For another user the servers are asked for the page, which
/// tells each server asked that this device is interested in that user: the chosen
/// server alone, and only if it does not show the page the next ones, at most
/// `MAX_SERVERS_ASKED` in all. Without a chosen server the first `MAX_SERVERS_ASKED` are
/// asked at once.
pub async fn web_link_to_profile(
    state: &Arc<AppState>,
    pubkey: Pubkey,
) -> CmdResult<Option<String>> {
    let path = protocol::links::user_page_path(&pubkey);
    // A Listed registration has a page too, without posts.
    web_link(state, &pubkey, &path, &["public", "listed"]).await
}

/// The address of the page of the post `id` of `author` on a discovery server that shows
/// it; as `web_link_to_profile`. A server shows the posts of Public registrations only.
pub async fn web_link_to_post(
    state: &Arc<AppState>,
    author: Pubkey,
    id: Id,
) -> CmdResult<Option<String>> {
    let path = protocol::links::post_page_path(&author, &id);
    web_link(state, &author, &path, &["public"]).await
}

/// The address of `path`, a page about `subject`, on the first server that shows it, the
/// server chosen for links before the others. `own_visibilities` are the visibilities of
/// a registration of the local user with which a server shows the page.
async fn web_link(
    state: &Arc<AppState>,
    subject: &Pubkey,
    path: &str,
    own_visibilities: &[&str],
) -> CmdResult<Option<String>> {
    let mut servers = state.storage.get_servers().await?;
    let chosen = get_link_server(state).await?;
    let chosen = chosen.and_then(|url| servers.iter().position(|server| server.url == url));
    if let Some(position) = chosen {
        servers[..=position].rotate_right(1);
    }
    if *subject == state.identity.read().await.master_pubkey {
        let registered = servers.iter().find(|server| {
            server.registered_at.is_some() && own_visibilities.contains(&server.visibility.as_str())
        });
        return Ok(registered.map(|server| page_url(&server.url, path)));
    }
    servers.truncate(MAX_SERVERS_ASKED);
    let (first, rest) = servers.split_at(usize::from(chosen.is_some()).min(servers.len()));
    if let Some(url) = first_showing(state, first, path).await {
        return Ok(Some(url));
    }
    Ok(first_showing(state, rest, path).await)
}

/// Ask `servers` at once whether they show the page at `path`. Returns its address on
/// the first of them, in their order, that does.
async fn first_showing(
    state: &Arc<AppState>,
    servers: &[ServerEntry],
    path: &str,
) -> Option<String> {
    let checks: Vec<_> = servers
        .iter()
        .map(|server| {
            let url = page_url(&server.url, path);
            let request = state.http_client.head(&url).timeout(PAGE_CHECK_TIMEOUT);
            tokio::spawn(async move {
                match request.send().await {
                    Ok(response) if response.status().is_success() => Some(url),
                    Ok(_) => None,
                    Err(e) => {
                        log::info!("[server] asking for a page failed: {e}");
                        None
                    }
                }
            })
        })
        .collect();
    let mut shown = None;
    for check in checks {
        if shown.is_some() {
            check.abort();
        } else if let Ok(Some(url)) = check.await {
            shown = Some(url);
        }
    }
    shown
}

/// The address of `path` on the server at `url`.
fn page_url(url: &str, path: &str) -> String {
    format!("{}{path}", url.trim_end_matches('/'))
}

pub async fn refresh_server_info(state: &Arc<AppState>, url: String) -> CmdResult<ServerInfo> {
    let url = stored_server_url(&state.storage, &url).await?;
    let info = fetch_server_info(&state.http_client, &url).await?;
    state
        .storage
        .update_server_info(&url, &info.name, &info.description, &info.node_id)
        .await?;
    Ok(info)
}

/// Build a signed registration request for the server at `url`.
async fn build_registration_request(
    identity: &crate::state::SharedIdentity,
    url: &str,
    visibility: Visibility,
    action: Option<&str>,
) -> RegistrationRequest {
    let (master_pubkey, transport_node_id, master_key) = {
        let id = identity.read().await;
        (
            id.master_pubkey.clone(),
            id.transport_node_id.clone(),
            id.master_key.clone(),
        )
    };
    let payload = RegistrationPayload {
        master_pubkey,
        transport_node_id,
        server_url: url.to_string(),
        timestamp: now_millis(),
        visibility,
        action: action.map(str::to_string),
    };
    let signature = sign_registration(&payload, &master_key);
    RegistrationRequest {
        master_pubkey: payload.master_pubkey,
        transport_node_id: payload.transport_node_id,
        server_url: payload.server_url,
        timestamp: payload.timestamp,
        visibility: payload.visibility,
        action: payload.action,
        signature,
    }
}

/// Send a signed registration with `visibility` to the server at `url` and record the
/// server as registered.
async fn register_inner(
    http_client: &reqwest::Client,
    storage: &Storage,
    identity: &crate::state::SharedIdentity,
    url: &str,
    visibility: Visibility,
) -> CmdResult<()> {
    let request = build_registration_request(identity, url, visibility, None).await;
    let resp = http_client
        .post(format!("{url}/api/v1/register"))
        .json(&request)
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(format!("registration failed: {}", describe_failure(resp).await).into());
    }
    storage
        .mark_server_registered(url, &visibility.to_string())
        .await
}

pub async fn register_with_server(
    state: &Arc<AppState>,
    url: String,
    visibility: String,
) -> CmdResult<()> {
    let vis: Visibility = visibility
        .parse()
        .map_err(|_: String| "invalid visibility")?;
    let url = stored_server_url(&state.storage, &url).await?;
    register_inner(
        &state.http_client,
        &state.storage,
        &state.identity,
        &url,
        vis,
    )
    .await?;
    if let Err(e) =
        sync_profile_to_server(&state.http_client, &state.storage, &state.identity, &url).await
    {
        // A profile the server refuses ends the registration; any other failure is retried
        // by the server profile task.
        if state
            .storage
            .get_server(&url)
            .await?
            .is_some_and(|server| server.registered_at.is_none())
        {
            return Err(e);
        }
        log::warn!("[server] profile sync to {url} after registration failed: {e}");
    }
    Ok(())
}

/// Register with the server `url` with the visibility of the user's profile, as
/// `register_with_server` does. Nothing is sent if the profile is Private, if there is no
/// profile, or if the user is already registered with the server. Returns the visibility
/// registered with, or `None` if nothing was sent.
pub async fn register_with_profile_visibility(
    state: &Arc<AppState>,
    url: String,
) -> CmdResult<Option<Visibility>> {
    let url = stored_server_url(&state.storage, &url).await?;
    if state
        .storage
        .get_server(&url)
        .await?
        .is_some_and(|server| server.registered_at.is_some())
    {
        return Ok(None);
    }
    let visibility = match crate::api::get_my_profile(state).await? {
        Some(profile) if profile.visibility != Visibility::Private => profile.visibility,
        _ => return Ok(None),
    };
    register_with_server(state, url, visibility.to_string()).await?;
    Ok(Some(visibility))
}

pub async fn unregister_from_server(state: &Arc<AppState>, url: String) -> CmdResult<()> {
    let url = stored_server_url(&state.storage, &url).await?;
    let request = build_registration_request(
        &state.identity,
        &url,
        Visibility::Public,
        Some(REGISTRATION_ACTION_UNREGISTER),
    )
    .await;
    let resp = state
        .http_client
        .delete(format!("{url}/api/v1/register"))
        .json(&request)
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(format!("unregistration failed: {}", describe_failure(resp).await).into());
    }
    state.storage.mark_server_unregistered(&url).await
}

/// Posts from the server's feed, newest first. Each post has passed `is_verified_post`.
pub async fn server_get_feed(
    state: &Arc<AppState>,
    url: String,
    limit: Option<i64>,
    before: Option<i64>,
) -> CmdResult<Vec<Post>> {
    let url = stored_server_url(&state.storage, &url).await?;
    let mut endpoint = format!(
        "{url}/api/v1/feed?limit={}",
        limit.unwrap_or(50).clamp(1, MAX_POST_PAGE)
    );
    if let Some(b) = before.filter(|b| *b >= 0) {
        endpoint.push_str(&format!("&before={b}"));
    }
    let response: PostsResponse = get_json(&state.http_client, endpoint, "feed request").await?;
    Ok(check_server_posts(response.posts))
}

pub async fn server_get_trending(
    state: &Arc<AppState>,
    url: String,
    limit: Option<i64>,
) -> CmdResult<TrendingResponse> {
    let url = stored_server_url(&state.storage, &url).await?;
    let endpoint = format!(
        "{url}/api/v1/trending?limit={}",
        limit.unwrap_or(10).clamp(1, MAX_LIST_PAGE)
    );
    get_json(&state.http_client, endpoint, "trending request").await
}

/// Return an error if a search query is longer than `MAX_SEARCH_QUERY_LEN` bytes.
fn check_search_query(query: &str) -> CmdResult<()> {
    if query.len() > MAX_SEARCH_QUERY_LEN {
        return Err(format!("search query is longer than {MAX_SEARCH_QUERY_LEN} bytes").into());
    }
    Ok(())
}

pub async fn server_search_users(
    state: &Arc<AppState>,
    url: String,
    query: String,
    limit: Option<i64>,
) -> CmdResult<UserSearchResponse> {
    check_search_query(&query)?;
    let url = stored_server_url(&state.storage, &url).await?;
    let endpoint = format!(
        "{url}/api/v1/users/search?q={}&limit={}",
        urlencoding::encode(&query),
        limit.unwrap_or(20).clamp(1, MAX_LIST_PAGE)
    );
    let response: UserSearchResponse =
        get_json(&state.http_client, endpoint, "user search").await?;
    let users = check_server_users(response.users);
    Ok(UserSearchResponse {
        total: users.len(),
        users,
        query,
    })
}

/// Posts matching `query` on the server. Each post has passed `is_verified_post`.
pub async fn server_search_posts(
    state: &Arc<AppState>,
    url: String,
    query: String,
    limit: Option<i64>,
    offset: Option<i64>,
) -> CmdResult<PostSearchResponse> {
    check_search_query(&query)?;
    let url = stored_server_url(&state.storage, &url).await?;
    let endpoint = format!(
        "{url}/api/v1/posts/search?q={}&limit={}&offset={}",
        urlencoding::encode(&query),
        limit.unwrap_or(20).clamp(1, MAX_LIST_PAGE),
        offset.unwrap_or(0).max(0)
    );
    let response: PostSearchResponse =
        get_json(&state.http_client, endpoint, "post search").await?;
    Ok(PostSearchResponse {
        posts: check_server_posts(response.posts),
        total: response.total.max(0),
        query,
    })
}

/// One page of the server's user list. `total` is the number of users the server reports.
pub async fn server_list_users(
    state: &Arc<AppState>,
    url: String,
    limit: Option<i64>,
    offset: Option<i64>,
) -> CmdResult<UserSearchResponse> {
    let url = stored_server_url(&state.storage, &url).await?;
    let endpoint = format!(
        "{url}/api/v1/users?limit={}&offset={}",
        limit.unwrap_or(20).clamp(1, MAX_LIST_PAGE),
        offset.unwrap_or(0).max(0)
    );
    let response: UserListResponse = get_json(&state.http_client, endpoint, "user list").await?;
    let users = check_server_users(response.users);
    let total = usize::try_from(response.total).unwrap_or(users.len());
    Ok(UserSearchResponse {
        total,
        users,
        query: String::new(),
    })
}

/// Send the stored own profile to a server the user is listed on, as a signed
/// `ProfileUpdateRequest`, and record its `updated_at` and the time as accepted by that
/// server. Called from `save_my_profile`, `register_with_server` and the task that sends
/// the profile to servers that lack its current version or did not receive it within
/// `SERVER_PROFILE_REFRESH`.
///
/// The server answers 410 if it expired the registration for inactivity; then the
/// registration is sent again with the stored visibility, and the profile after it. It
/// answers 404 if it holds no registration (also after an unregistration from another
/// device of the user) and 403 if the profile ended the registration (a Private
/// profile). Then the server is recorded as not registered, so the profile is not sent to
/// it again, and an error is returned.
pub(crate) async fn sync_profile_to_server(
    http_client: &reqwest::Client,
    storage: &Storage,
    identity: &crate::state::SharedIdentity,
    url: &str,
) -> CmdResult<()> {
    let url = stored_server_url(storage, url).await?;
    let mut registered_again = false;
    loop {
        // Signs the stored profile again if its signature does not verify under the
        // master key.
        let profile = crate::announcement::build_own_identity_response(storage, identity)
            .await?
            .profile
            .ok_or("no profile to sync")?;
        let (master_pubkey, master_key) = {
            let id = identity.read().await;
            (id.master_pubkey.clone(), id.master_key.clone())
        };
        let timestamp = now_millis();
        let updated_at = profile.updated_at;
        let signature = sign_profile_update(&master_pubkey, &url, timestamp, &profile, &master_key);
        let request = ProfileUpdateRequest {
            master_pubkey,
            server_url: url.clone(),
            timestamp,
            profile,
            signature,
        };

        let resp = http_client
            .put(format!("{url}/api/v1/register"))
            .json(&request)
            .send()
            .await?;
        let status = resp.status();
        if status == reqwest::StatusCode::GONE && !registered_again {
            let visibility: Visibility = storage
                .get_server(&url)
                .await?
                .ok_or("unknown server")?
                .visibility
                .parse()
                .map_err(|_: String| "invalid stored visibility")?;
            log::info!("[server] {url} expired the registration; registering again");
            if let Err(e) = register_inner(http_client, storage, identity, &url, visibility).await {
                storage.mark_server_unregistered(&url).await?;
                return Err(format!(
                    "the server expired the registration and refused a new one: {e}"
                )
                .into());
            }
            registered_again = true;
            continue;
        }
        if status == reqwest::StatusCode::NOT_FOUND
            || status == reqwest::StatusCode::FORBIDDEN
            || status == reqwest::StatusCode::GONE
        {
            let failure = describe_failure(resp).await;
            storage.mark_server_unregistered(&url).await?;
            return Err(format!("the server removed the registration: {failure}").into());
        }
        if !status.is_success() {
            return Err(format!("profile sync failed: {}", describe_failure(resp).await).into());
        }
        return storage
            .mark_server_profile_synced(&url, updated_at, now_millis())
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use protocol::test_util::*;

    #[test]
    fn server_url_is_normalized() {
        assert_eq!(
            normalize_server_url(" https://Example.COM/ ").unwrap(),
            "https://example.com"
        );
        assert_eq!(
            normalize_server_url("http://127.0.0.1:3000").unwrap(),
            "http://127.0.0.1:3000"
        );
        assert_eq!(
            normalize_server_url("https://example.com:443/base/").unwrap(),
            "https://example.com/base"
        );
    }

    #[test]
    fn server_url_rejects_other_schemes_and_parts() {
        for bad in [
            "foo",
            "",
            "ftp://example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "example.com:3000",
            "https://user:pw@example.com",
            "https://example.com/?q=1",
            "https://example.com/#frag",
        ] {
            assert!(normalize_server_url(bad).is_err(), "accepted {bad:?}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_SERVER_URL_LEN));
        assert!(normalize_server_url(&long).is_err());
    }

    #[test]
    fn server_message_is_sanitized_and_truncated() {
        assert_eq!(sanitize_message("a\n\tb\u{0}  c"), "a b c");
        let long = "\u{65e5}".repeat(MAX_ERROR_MESSAGE_CHARS * 2);
        assert_eq!(
            sanitize_message(&long).chars().count(),
            MAX_ERROR_MESSAGE_CHARS
        );
    }

    fn signed_server_post(key: &SecretKey, content: &str) -> Post {
        let mut post = Post {
            id: Id::default(),
            author: Pubkey::from(key.public()),
            content: content.to_string(),
            timestamp: now_millis(),
            media: vec![protocol::MediaAttachment {
                hash: BlobHash::default(),
                ticket: "t".to_string(),
                mime_type: "image/png".to_string(),
                filename: "a.png".to_string(),
                size: 1,
                poster: None,
            }],
            reply_to: None,
            reply_to_author: None,
            quote_of: None,
            quote_of_author: None,
            signature: Signature::default(),
        };
        protocol::sign_post(&mut post, key);
        post
    }

    #[test]
    fn server_post_is_verified() {
        let key = SecretKey::from_bytes(&[4u8; 32]);
        let server_post = signed_server_post(&key, "hello");
        assert!(is_verified_post(&server_post));

        // A signature that its author did not make.
        let mut forged = signed_server_post(&key, "hello");
        forged.signature =
            signed_server_post(&SecretKey::from_bytes(&[5u8; 32]), "hello").signature;
        assert!(!is_verified_post(&forged));

        // Repeated ids are dropped.
        let checked = check_server_posts(vec![server_post.clone(), server_post, forged]);
        assert_eq!(checked.len(), 1);
    }

    #[test]
    fn server_post_with_changed_fields_is_dropped() {
        let key = SecretKey::from_bytes(&[4u8; 32]);

        // Content that the id does not cover.
        let mut changed = signed_server_post(&key, "hello");
        changed.content = "other text".to_string();
        assert!(!is_verified_post(&changed));

        // Author replaced by another identity.
        let mut reattributed = signed_server_post(&key, "hello");
        reattributed.author = Pubkey::from(SecretKey::from_bytes(&[5u8; 32]).public());
        assert!(!is_verified_post(&reattributed));

        // Attachments the server left out.
        let mut dropped_media = signed_server_post(&key, "hello");
        dropped_media.media.clear();
        assert!(!is_verified_post(&dropped_media));
    }

    /// Serve `response` (a complete HTTP/1.1 response) to every connection on an ephemeral
    /// local port. Returns the base URL.
    async fn serve_canned_response(response: Vec<u8>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let response = response.clone();
                tokio::spawn(async move {
                    // Read the request head, then answer and close.
                    let mut request = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(n) if n > 0 => request.extend_from_slice(&buf[..n]),
                            _ => break,
                        }
                    }
                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        url
    }

    /// HTTP client for tests. reqwest requires a process-wide rustls crypto provider,
    /// which `crate::start` installs in the app.
    fn test_client() -> reqwest::Client {
        crate::setup::install_crypto_provider();
        reqwest::Client::new()
    }

    fn http_response(status: &str, content_length: bool, body: &[u8]) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
        if content_length {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        let mut response = head.into_bytes();
        response.extend_from_slice(body);
        response
    }

    #[tokio::test]
    async fn response_body_is_read_up_to_the_limit() {
        let client = test_client();
        for content_length in [true, false] {
            let url =
                serve_canned_response(http_response("200 OK", content_length, &[b'a'; 5000])).await;

            let resp = client.get(&url).send().await.unwrap();
            assert_eq!(read_body(resp, 5000).await.unwrap().len(), 5000);

            let resp = client.get(&url).send().await.unwrap();
            assert!(read_body(resp, 4999).await.is_err());
        }
    }

    #[tokio::test]
    async fn json_response_with_unexpected_format_does_not_echo_the_body() {
        let client = test_client();
        let url = serve_canned_response(http_response(
            "200 OK",
            true,
            br#"{"name": "<script>secret</script>"}"#,
        ))
        .await;
        let err = get_json::<ServerInfo>(&client, url, "server info request")
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains("script"), "{err}");

        let info = serde_json::json!({
            "name": "n".repeat(500), "description": "d", "version": "1", "node_id": seeded_pk(1),
            "registered_users": 1, "total_posts": 2, "uptime_seconds": 3,
            "registration_open": true, "retention_days": 0,
        });
        let url =
            serve_canned_response(http_response("200 OK", true, info.to_string().as_bytes())).await;
        let info = fetch_server_info(&client, &url).await.unwrap();
        assert_eq!(info.name.chars().count(), MAX_SERVER_NAME_CHARS);
        assert_eq!(info.node_id, seeded_pk(1));
    }

    #[tokio::test]
    async fn failure_description_holds_status_and_bounded_message() {
        let client = test_client();

        let body =
            serde_json::json!({ "message": format!("bad\n\u{7}request {}", "x".repeat(5000)) });
        let url = serve_canned_response(http_response(
            "400 Bad Request",
            true,
            body.to_string().as_bytes(),
        ))
        .await;
        let resp = client.get(&url).send().await.unwrap();
        // The JSON is cut at MAX_ERROR_BODY_BYTES and no longer parses, so the start of
        // the text is used.
        let text = describe_failure(resp).await;
        assert!(text.starts_with("400 Bad Request: "), "{text}");
        assert!(text.chars().count() <= "400 Bad Request: ".len() + MAX_ERROR_MESSAGE_CHARS);
        assert!(!text.chars().any(char::is_control));

        let url = serve_canned_response(http_response(
            "403 Forbidden",
            true,
            br#"{"message":"registration is closed"}"#,
        ))
        .await;
        let resp = client.get(&url).send().await.unwrap();
        assert_eq!(
            describe_failure(resp).await,
            "403 Forbidden: registration is closed"
        );

        let url =
            serve_canned_response(http_response("500 Internal Server Error", true, b"")).await;
        let resp = client.get(&url).send().await.unwrap();
        assert_eq!(describe_failure(resp).await, "500 Internal Server Error");
    }

    #[test]
    fn server_users_with_repeated_keys_are_dropped() {
        let key = Pubkey::from(SecretKey::from_bytes(&[3u8; 32]).public());
        let user = |pubkey: &Pubkey, node: Option<Pubkey>| ServerUser {
            pubkey: pubkey.clone(),
            display_name: None,
            bio: None,
            avatar_hash: None,
            visibility: "public".to_string(),
            registered_at: 0,
            post_count: 0,
            latest_post_at: None,
            transport_node_id: node,
        };
        let checked = check_server_users(vec![
            user(&key, Some(seeded_pk(4))),
            user(&seeded_pk(5), None),
            user(&key, None),
        ]);
        assert_eq!(checked.len(), 2);
        assert_eq!(checked[0].pubkey, key);
        assert_eq!(checked[0].transport_node_id, Some(seeded_pk(4)));
        assert_eq!(checked[1].pubkey, seeded_pk(5));
    }

    /// Answer the requests on an ephemeral local port with `responses` in order, one per
    /// connection, after reading each request with its body. Returns the base URL and the
    /// methods of the requests received.
    async fn serve_responses(
        responses: Vec<Vec<u8>>,
    ) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let methods = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = methods.clone();
        tokio::spawn(async move {
            for response in responses {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
                let head_end = loop {
                    if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    let n = socket.read(&mut buf).await.unwrap();
                    request.extend_from_slice(&buf[..n]);
                };
                let head = String::from_utf8_lossy(&request[..head_end]).to_lowercase();
                let body_len: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |len| len.trim().parse().unwrap());
                while request.len() < head_end + body_len {
                    let n = socket.read(&mut buf).await.unwrap();
                    request.extend_from_slice(&buf[..n]);
                }
                seen.lock()
                    .unwrap()
                    .push(head.split(' ').next().unwrap().to_uppercase());
                socket.write_all(&response).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        (url, methods)
    }

    /// A storage with the own profile and the server at `url` recorded as registered.
    async fn registered_storage(url: &str) -> (Storage, crate::state::SharedIdentity, u64) {
        let identity = Arc::new(tokio::sync::RwLock::new(crate::state::Identity::new(
            SecretKey::from_bytes(&[7u8; 32]),
            SecretKey::from_bytes(&[8u8; 32]),
        )));
        let storage = Storage::open_in_memory().await.unwrap();
        let master_pubkey = identity.read().await.master_pubkey.clone();
        let profile = protocol::Profile {
            display_name: "name".to_string(),
            bio: String::new(),
            avatar_hash: None,
            avatar_ticket: None,
            visibility: Visibility::Public,
            updated_at: 1_000,
            signature: Signature::default(),
        };
        storage
            .save_profile(&master_pubkey, &profile)
            .await
            .unwrap();
        storage.add_server(url, "", "", &pk("")).await.unwrap();
        storage.mark_server_registered(url, "public").await.unwrap();
        // The profile is signed when it is sent, one millisecond newer.
        (storage, identity, 1_001)
    }

    /// A server that expired the registration (410) receives a new registration, then
    /// the profile.
    #[tokio::test]
    async fn expired_registration_is_sent_again_before_the_profile() {
        let (url, methods) = serve_responses(vec![
            http_response("410 Gone", true, br#"{"message":"expired"}"#),
            http_response("201 Created", true, b"{}"),
            http_response("200 OK", true, b"{}"),
        ])
        .await;
        let (storage, identity, updated_at) = registered_storage(&url).await;

        sync_profile_to_server(&test_client(), &storage, &identity, &url)
            .await
            .unwrap();
        assert_eq!(*methods.lock().unwrap(), vec!["PUT", "POST", "PUT"]);
        let server = storage.get_server(&url).await.unwrap().unwrap();
        assert!(server.registered_at.is_some());
        assert!(
            storage
                .get_servers_to_send_profile(updated_at, now_millis() - 60_000)
                .await
                .unwrap()
                .is_empty(),
            "the server accepted the current profile now"
        );
    }

    /// A server without the registration (404), as after an unregistration from another
    /// device of the user, is recorded as not registered and receives nothing more.
    #[tokio::test]
    async fn missing_registration_is_recorded_as_not_registered() {
        let (url, methods) = serve_responses(vec![http_response(
            "404 Not Found",
            true,
            br#"{"message":"user not registered"}"#,
        )])
        .await;
        let (storage, identity, _) = registered_storage(&url).await;

        assert!(
            sync_profile_to_server(&test_client(), &storage, &identity, &url)
                .await
                .is_err()
        );
        assert_eq!(*methods.lock().unwrap(), vec!["PUT"]);
        let server = storage.get_server(&url).await.unwrap().unwrap();
        assert!(server.registered_at.is_none());
    }
}
