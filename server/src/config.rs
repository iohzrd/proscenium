use serde::Deserialize;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default)]
    pub trending: TrendingConfig,
    #[serde(default)]
    pub media: MediaConfig,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default = "default_name")]
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The address of the HTTP listener. The default takes connections only from this
    /// host, from the reverse proxy that terminates TLS.
    #[serde(default = "default_listen")]
    pub listen_addr: String,
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
    /// Base URL clients use for this server (`http://` or `https://`). Registration
    /// requests are signed over this value. Required.
    pub public_url: String,
    #[serde(default = "default_true")]
    pub registration_open: bool,
    /// How to reach the operator, usually an email address. The policy pages show it in
    /// place of `[CONTACT EMAIL]`.
    #[serde(default)]
    pub contact: Option<String>,
    /// Addresses of reverse proxies whose `X-Forwarded-For` header names the client. A
    /// request from another address is counted for its own address, whatever its headers
    /// say. The default trusts a proxy on the same host (`127.0.0.1` and `::1`).
    #[serde(default = "default_trusted_proxies")]
    pub trusted_proxies: Vec<IpAddr>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    /// Maximum number of active registrations.
    #[serde(default = "default_max_users")]
    pub max_registered_users: u32,
    /// Maximum number of posts stored per user.
    #[serde(default = "default_max_posts")]
    pub max_posts_per_user: u32,
    /// Maximum number of interactions stored per user. Above it the oldest are deleted.
    #[serde(default = "default_max_interactions")]
    pub max_interactions_per_user: u32,
    /// Maximum number of post deletions, and of interaction deletions, stored per user.
    /// Above it the oldest are deleted, and a post or interaction they named can be stored
    /// again. A sync sends at most the newest 10,000 deletions; a lower value makes the
    /// syncs of a user with more deletions send them every time.
    #[serde(default = "default_max_tombstones")]
    pub max_tombstones_per_user: u32,
    /// How long to keep posts and interactions (in days). 0 means keep forever.
    #[serde(default)]
    pub retention_days: u64,
    /// Days without an accepted signed request or completed sync after which a
    /// registration is deactivated. Clients send their profile at least weekly. 0 means
    /// never.
    #[serde(default = "default_registration_expiry_days")]
    pub registration_expiry_days: u64,
    /// Maximum number of HTTP requests handled at the same time.
    #[serde(default = "default_max_requests")]
    pub max_concurrent_requests: usize,
    /// Maximum number of open HTTP connections. Further connections wait in the
    /// system's queue until one closes.
    #[serde(default = "default_max_connections")]
    pub max_connections: usize,
    /// Maximum number of reports stored within an hour, from the report form and the
    /// reports API together. Reports about the safety of children are counted on their
    /// own, with ten times this limit, so a flood of other reports cannot crowd them
    /// out. 0 closes both.
    #[serde(default = "default_max_reports")]
    pub max_reports_per_hour: u32,
    /// Requests to `/api/v1/register` (all three methods) accepted from one client
    /// address within an hour. 0 means no limit per address.
    #[serde(default = "default_register_requests_per_address")]
    pub register_requests_per_address_per_hour: u32,
    /// Registrations created or reactivated from one client address within a day. 0
    /// means no limit per address.
    #[serde(default = "default_registrations_per_address")]
    pub registrations_per_address_per_day: u32,
    /// Reports accepted from one client address within an hour, from the report form and
    /// the reports API together. 0 means no limit per address.
    #[serde(default = "default_reports_per_address")]
    pub reports_per_address_per_hour: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncConfig {
    /// Minutes between two periodic rounds, which request a sync of each public user.
    #[serde(default = "default_sync_interval")]
    pub interval_minutes: u64,
    /// A round skips a user whose feed topic has a neighbor, so gossip delivers their
    /// content, and whose last sync completed less than this many minutes ago. 0 syncs
    /// every user in every round.
    #[serde(default = "default_connected_sync_interval")]
    pub connected_interval_minutes: u64,
    #[serde(default = "default_true")]
    pub startup_sync: bool,
    /// Maximum number of peer syncs running at the same time.
    #[serde(default = "default_max_syncs")]
    pub max_concurrent_syncs: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrendingConfig {
    #[serde(default = "default_trending_interval")]
    pub recompute_interval_minutes: u64,
    #[serde(default = "default_trending_window")]
    pub window_hours: u64,
}

/// The media of posts and the avatars, which the server fetches from the users' devices
/// and serves to its web pages.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaConfig {
    /// Whether media is fetched and served. Without it the pages name the files and
    /// show no picture.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The largest file fetched, in MiB.
    #[serde(default = "default_media_file_mb")]
    pub max_file_mb: u64,
    /// The most media stored for one user, in MiB.
    #[serde(default = "default_media_user_mb")]
    pub max_user_mb: u64,
    /// The most media stored in all, in MiB.
    #[serde(default = "default_media_total_mb")]
    pub max_total_mb: u64,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_file_mb: default_media_file_mb(),
            max_user_mb: default_media_user_mb(),
            max_total_mb: default_media_total_mb(),
        }
    }
}

fn default_media_file_mb() -> u64 {
    (protocol::MAX_BLOB_SIZE / (1024 * 1024)) as u64
}
fn default_media_user_mb() -> u64 {
    500
}
fn default_media_total_mb() -> u64 {
    20 * 1024
}

fn default_name() -> String {
    "Proscenium Gateway".to_string()
}
fn default_listen() -> String {
    "127.0.0.1:3000".to_string()
}
fn default_data_dir() -> PathBuf {
    PathBuf::from("./data")
}
fn default_true() -> bool {
    true
}
fn default_trusted_proxies() -> Vec<IpAddr> {
    vec![
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ]
}
fn default_max_users() -> u32 {
    10_000
}
fn default_registration_expiry_days() -> u64 {
    30
}
fn default_max_posts() -> u32 {
    10000
}
fn default_max_interactions() -> u32 {
    50_000
}
fn default_max_tombstones() -> u32 {
    protocol::MAX_SYNC_TOMBSTONES as u32
}
fn default_register_requests_per_address() -> u32 {
    60
}
fn default_registrations_per_address() -> u32 {
    20
}
fn default_reports_per_address() -> u32 {
    10
}
fn default_max_requests() -> usize {
    256
}
fn default_max_connections() -> usize {
    1024
}
fn default_max_reports() -> u32 {
    60
}
fn default_sync_interval() -> u64 {
    30
}
fn default_connected_sync_interval() -> u64 {
    60
}
fn default_max_syncs() -> usize {
    10
}
fn default_trending_interval() -> u64 {
    5
}
fn default_trending_window() -> u64 {
    24
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_registered_users: default_max_users(),
            max_posts_per_user: default_max_posts(),
            max_interactions_per_user: default_max_interactions(),
            max_tombstones_per_user: default_max_tombstones(),
            retention_days: 0,
            registration_expiry_days: default_registration_expiry_days(),
            max_concurrent_requests: default_max_requests(),
            max_connections: default_max_connections(),
            max_reports_per_hour: default_max_reports(),
            register_requests_per_address_per_hour: default_register_requests_per_address(),
            registrations_per_address_per_day: default_registrations_per_address(),
            reports_per_address_per_hour: default_reports_per_address(),
        }
    }
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            interval_minutes: default_sync_interval(),
            connected_interval_minutes: default_connected_sync_interval(),
            startup_sync: true,
            max_concurrent_syncs: default_max_syncs(),
        }
    }
}

impl Default for TrendingConfig {
    fn default() -> Self {
        Self {
            recompute_interval_minutes: default_trending_interval(),
            window_hours: default_trending_window(),
        }
    }
}

/// Normalize `url` as the client does before it signs a request: parse it (which lowercases
/// the scheme and host and drops a default port) and remove trailing `/`. A string that
/// does not parse is returned with trailing `/` removed.
pub fn normalize_url(url: &str) -> String {
    match url::Url::parse(url.trim()) {
        Ok(parsed) => parsed.as_str().trim_end_matches('/').to_string(),
        Err(_) => url.trim().trim_end_matches('/').to_string(),
    }
}

impl Config {
    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        Self::parse(&content)
    }

    /// Parse and validate a TOML document. Unknown keys are errors.
    pub fn parse(content: &str) -> anyhow::Result<Self> {
        let mut config: Config = toml::from_str(content)?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&mut self) -> anyhow::Result<()> {
        let url = normalize_url(&self.server.public_url);
        let host = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .ok_or_else(|| {
                anyhow::anyhow!("server.public_url must start with http:// or https://")
            })?;
        if host.is_empty() || host.starts_with('/') || host.chars().any(char::is_whitespace) {
            anyhow::bail!("server.public_url has no host");
        }
        self.server.public_url = url;

        let at_least_one = [
            (
                "limits.max_concurrent_requests",
                self.limits.max_concurrent_requests as u64,
            ),
            ("limits.max_connections", self.limits.max_connections as u64),
            (
                "sync.max_concurrent_syncs",
                self.sync.max_concurrent_syncs as u64,
            ),
            ("sync.interval_minutes", self.sync.interval_minutes),
            (
                "trending.recompute_interval_minutes",
                self.trending.recompute_interval_minutes,
            ),
            ("trending.window_hours", self.trending.window_hours),
        ];
        for (name, value) in at_least_one {
            if value == 0 {
                anyhow::bail!("{name} must be at least 1");
            }
        }
        Ok(())
    }

    /// The address the HTTP listener binds. `port` replaces only the port of
    /// `server.listen_addr`; the configured host is kept.
    pub fn listen_addr(&self, port: Option<u16>) -> anyhow::Result<String> {
        let Some(port) = port else {
            return Ok(self.server.listen_addr.clone());
        };
        let (host, _) =
            self.server.listen_addr.rsplit_once(':').ok_or_else(|| {
                anyhow::anyhow!("server.listen_addr must have the form host:port")
            })?;
        Ok(format!("{host}:{port}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_url_is_required_and_normalized() {
        assert!(Config::parse("[server]\n").is_err());
        assert!(Config::parse("[server]\npublic_url = \"example.test\"\n").is_err());
        assert!(Config::parse("[server]\npublic_url = \"https://\"\n").is_err());
        let config = Config::parse("[server]\npublic_url = \"https://example.test/\"\n").unwrap();
        assert_eq!(config.server.public_url, "https://example.test");
        assert_eq!(config.limits.max_registered_users, 10_000);
        assert_eq!(config.limits.registration_expiry_days, 30);
        assert_eq!(config.limits.max_interactions_per_user, 50_000);
        assert_eq!(config.limits.max_tombstones_per_user, 10_000);
        assert_eq!(config.server.trusted_proxies.len(), 2);
        assert_eq!(config.server.listen_addr, "127.0.0.1:3000");
        assert_eq!(config.sync.interval_minutes, 30);
        assert_eq!(config.sync.connected_interval_minutes, 60);
    }

    #[test]
    fn trusted_proxies_are_addresses() {
        let doc =
            "[server]\npublic_url = \"https://example.test\"\ntrusted_proxies = [\"10.0.0.2\"]\n";
        let config = Config::parse(doc).unwrap();
        assert_eq!(
            config.server.trusted_proxies,
            vec!["10.0.0.2".parse::<IpAddr>().unwrap()]
        );
        let doc =
            "[server]\npublic_url = \"https://example.test\"\ntrusted_proxies = [\"proxy\"]\n";
        assert!(Config::parse(doc).is_err());
        let doc = "[server]\npublic_url = \"https://example.test\"\ntrusted_proxies = []\n";
        assert!(
            Config::parse(doc)
                .unwrap()
                .server
                .trusted_proxies
                .is_empty()
        );
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let doc = "[server]\npublic_url = \"https://example.test\"\nregistration_opne = false\n";
        assert!(Config::parse(doc).is_err());
        let doc = "[server]\npublic_url = \"https://example.test\"\n[limit]\nretention_days = 1\n";
        assert!(Config::parse(doc).is_err());
    }

    #[test]
    fn zero_limits_are_rejected() {
        let doc =
            "[server]\npublic_url = \"https://example.test\"\n[sync]\nmax_concurrent_syncs = 0\n";
        assert!(Config::parse(doc).is_err());
    }

    #[test]
    fn port_override_keeps_configured_host() {
        let doc =
            "[server]\npublic_url = \"https://example.test\"\nlisten_addr = \"127.0.0.1:3000\"\n";
        let config = Config::parse(doc).unwrap();
        assert_eq!(config.listen_addr(None).unwrap(), "127.0.0.1:3000");
        assert_eq!(config.listen_addr(Some(8080)).unwrap(), "127.0.0.1:8080");

        let doc = "[server]\npublic_url = \"https://example.test\"\nlisten_addr = \"[::1]:3000\"\n";
        let config = Config::parse(doc).unwrap();
        assert_eq!(config.listen_addr(Some(8080)).unwrap(), "[::1]:8080");
    }

    #[test]
    fn normalize_url_matches_the_client_normalization() {
        assert_eq!(normalize_url("https://a.test/"), "https://a.test");
        assert_eq!(normalize_url("https://a.test"), "https://a.test");
        assert_eq!(normalize_url("https://a.test//"), "https://a.test");
        assert_eq!(
            normalize_url("HTTPS://A.Test:443/base/"),
            "https://a.test/base"
        );
        assert_eq!(normalize_url(" http://a.test:8080 "), "http://a.test:8080");
    }
}
