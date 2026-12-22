//! Limits per client address on the routes that write without an existing registration:
//! registration and reports. The client address is the peer address of the connection,
//! or, behind a reverse proxy listed in `server.trusted_proxies`, the address the proxy
//! names in `X-Forwarded-For`.

use super::AppState;
use crate::config::LimitsConfig;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;

/// Addresses with a bucket at most. A new address past it takes the place of the bucket
/// updated longest ago, which is the closest to full again.
const MAX_TRACKED_ADDRESSES: usize = 100_000;
/// Minimum time between two removals of full buckets.
const PRUNE_INTERVAL: Duration = Duration::from_secs(60);

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The address a request is counted for. An IPv6 address is reduced to its /64 network,
/// which one host usually holds whole. `None` is the shared bucket of the requests
/// without a peer address.
pub type AddressKey = Option<IpAddr>;

/// The client address of a request, from `client_address`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientAddress(pub Option<IpAddr>);

impl FromRequestParts<AppState> for ClientAddress {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Infallible> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());
        Ok(Self(client_address(
            peer,
            &parts.headers,
            &state.config.server.trusted_proxies,
        )))
    }
}

/// The client address of a request that arrived from `peer`. If `peer` is one of
/// `trusted_proxies`, the entries of `X-Forwarded-For` are read from the right, as each
/// proxy appends the address it received the request from, and the first that is not a
/// trusted proxy is the client. Entries left of it were written by the client and are
/// ignored. Without such an entry, or with an entry that is not an address, `peer` is the
/// client.
pub fn client_address(
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    trusted_proxies: &[IpAddr],
) -> Option<IpAddr> {
    let peer = peer.map(|ip| ip.to_canonical())?;
    let trusted = |ip: &IpAddr| trusted_proxies.iter().any(|p| p.to_canonical() == *ip);
    if !trusted(&peer) {
        return Some(peer);
    }
    let headers: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    for entry in headers.iter().rev().flat_map(|value| value.rsplit(',')) {
        let Some(ip) = parse_forwarded(entry.trim()) else {
            return Some(peer);
        };
        if !trusted(&ip) {
            return Some(ip);
        }
    }
    Some(peer)
}

/// An `X-Forwarded-For` entry: an address, with or without a port.
fn parse_forwarded(entry: &str) -> Option<IpAddr> {
    entry
        .parse::<IpAddr>()
        .or_else(|_| entry.parse::<SocketAddr>().map(|addr| addr.ip()))
        .ok()
        .map(|ip| ip.to_canonical())
}

/// The bucket key of `address`.
fn address_key(address: Option<IpAddr>) -> AddressKey {
    match address? {
        IpAddr::V4(ip) => Some(IpAddr::V4(ip)),
        IpAddr::V6(ip) => {
            let network = u128::from(ip) & !((1u128 << 64) - 1);
            Some(IpAddr::V6(Ipv6Addr::from(network)))
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    updated: Instant,
}

#[derive(Debug)]
struct Buckets {
    by_address: HashMap<AddressKey, Bucket>,
    /// The keys of `by_address` by the `updated` time of their bucket, oldest first.
    by_update: BTreeSet<(Instant, AddressKey)>,
    pruned_at: Instant,
}

impl Buckets {
    fn remove(&mut self, key: &AddressKey) {
        if let Some(bucket) = self.by_address.remove(key) {
            self.by_update.remove(&(bucket.updated, *key));
        }
    }
}

/// A token bucket per client address: `count` requests at once, refilled at `count` per
/// `period`. A limiter with `count` 0 accepts everything.
#[derive(Debug)]
pub struct RateLimiter {
    capacity: f64,
    per_second: f64,
    buckets: Mutex<Buckets>,
}

impl RateLimiter {
    pub fn new(count: u32, period: Duration) -> Self {
        Self {
            capacity: f64::from(count),
            per_second: f64::from(count) / period.as_secs_f64(),
            buckets: Mutex::new(Buckets {
                by_address: HashMap::new(),
                by_update: BTreeSet::new(),
                pruned_at: Instant::now(),
            }),
        }
    }

    /// Take one token of the bucket of `address` at `now`. Returns false, and takes
    /// nothing, if the bucket is empty.
    pub fn try_acquire(&self, address: Option<IpAddr>, now: Instant) -> bool {
        self.with_bucket(address, now, |bucket| {
            if bucket.tokens >= 1.0 {
                bucket.tokens -= 1.0;
                true
            } else {
                false
            }
        })
    }

    /// Whether the bucket of `address` holds a token at `now`. Takes nothing.
    pub fn has_token(&self, address: Option<IpAddr>, now: Instant) -> bool {
        self.with_bucket(address, now, |bucket| bucket.tokens >= 1.0)
    }

    /// Run `f` on the bucket of `address`, refilled up to `now`. A new bucket is full.
    fn with_bucket(
        &self,
        address: Option<IpAddr>,
        now: Instant,
        f: impl FnOnce(&mut Bucket) -> bool,
    ) -> bool {
        if self.capacity == 0.0 {
            return true;
        }
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let buckets = &mut *guard;
        if now.saturating_duration_since(buckets.pruned_at) >= PRUNE_INTERVAL {
            buckets.pruned_at = now;
            buckets
                .by_address
                .retain(|_, bucket| self.refilled(*bucket, now) < self.capacity);
            let by_address = &buckets.by_address;
            buckets
                .by_update
                .retain(|(_, key)| by_address.contains_key(key));
        }
        let key = address_key(address);
        let mut bucket = match buckets.by_address.get(&key) {
            Some(bucket) => {
                let bucket = *bucket;
                buckets.by_update.remove(&(bucket.updated, key));
                bucket
            }
            None => {
                if buckets.by_address.len() >= MAX_TRACKED_ADDRESSES
                    && let Some((_, oldest)) = buckets.by_update.first().copied()
                {
                    buckets.remove(&oldest);
                }
                Bucket {
                    tokens: self.capacity,
                    updated: now,
                }
            }
        };
        bucket.tokens = self.refilled(bucket, now);
        bucket.updated = now;
        let result = f(&mut bucket);
        buckets.by_address.insert(key, bucket);
        buckets.by_update.insert((now, key));
        result
    }

    /// The tokens of `bucket` at `now`.
    fn refilled(&self, bucket: Bucket, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(bucket.updated).as_secs_f64();
        (bucket.tokens + elapsed * self.per_second).min(self.capacity)
    }

    #[cfg(test)]
    fn tracked(&self) -> usize {
        self.buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .by_address
            .len()
    }
}

/// The limiters of `[limits]` per client address.
#[derive(Debug)]
pub struct RateLimits {
    /// `register_requests_per_address_per_hour`.
    pub register_requests: RateLimiter,
    /// `registrations_per_address_per_day`.
    pub new_registrations: RateLimiter,
    /// `reports_per_address_per_hour`.
    pub reports: RateLimiter,
}

impl RateLimits {
    pub fn new(limits: &LimitsConfig) -> Self {
        Self {
            register_requests: RateLimiter::new(
                limits.register_requests_per_address_per_hour,
                HOUR,
            ),
            new_registrations: RateLimiter::new(limits.registrations_per_address_per_day, DAY),
            reports: RateLimiter::new(limits.reports_per_address_per_hour, HOUR),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn forwarded(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append("x-forwarded-for", HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn forwarded_address_is_used_only_from_a_trusted_proxy() {
        let proxies = [ip("127.0.0.1"), ip("::1")];
        let headers = forwarded(&["198.51.100.7"]);
        // From the proxy: the address it names.
        assert_eq!(
            client_address(Some(ip("127.0.0.1")), &headers, &proxies),
            Some(ip("198.51.100.7"))
        );
        // From anyone else: the peer, whatever the header says.
        assert_eq!(
            client_address(Some(ip("203.0.113.9")), &headers, &proxies),
            Some(ip("203.0.113.9"))
        );
        assert_eq!(
            client_address(Some(ip("127.0.0.1")), &headers, &[]),
            Some(ip("127.0.0.1"))
        );
        // No header, and no peer address.
        assert_eq!(
            client_address(Some(ip("::1")), &HeaderMap::new(), &proxies),
            Some(ip("::1"))
        );
        assert_eq!(client_address(None, &headers, &proxies), None);
    }

    #[test]
    fn entries_the_client_wrote_are_ignored() {
        let proxies = [ip("127.0.0.1"), ip("10.0.0.2")];
        // The client sent "1.2.3.4"; the proxy appended the address it saw.
        let headers = forwarded(&["1.2.3.4, 198.51.100.7"]);
        assert_eq!(
            client_address(Some(ip("127.0.0.1")), &headers, &proxies),
            Some(ip("198.51.100.7"))
        );
        // Two proxies, the second in a header of its own, and a port.
        let headers = forwarded(&["1.2.3.4, 198.51.100.7:4711", "10.0.0.2"]);
        assert_eq!(
            client_address(Some(ip("127.0.0.1")), &headers, &proxies),
            Some(ip("198.51.100.7"))
        );
        // An entry that is not an address: the proxy is counted.
        let headers = forwarded(&["1.2.3.4, unknown"]);
        assert_eq!(
            client_address(Some(ip("127.0.0.1")), &headers, &proxies),
            Some(ip("127.0.0.1"))
        );
        // An IPv4 address mapped into IPv6 is the IPv4 address.
        assert_eq!(
            client_address(
                Some(ip("::ffff:127.0.0.1")),
                &forwarded(&["::ffff:198.51.100.7"]),
                &proxies
            ),
            Some(ip("198.51.100.7"))
        );
    }

    #[test]
    fn a_bucket_empties_and_refills() {
        let limiter = RateLimiter::new(3, HOUR);
        let t0 = Instant::now();
        let a = Some(ip("198.51.100.7"));
        let b = Some(ip("198.51.100.8"));
        for _ in 0..3 {
            assert!(limiter.try_acquire(a, t0));
        }
        assert!(!limiter.try_acquire(a, t0));
        assert!(!limiter.has_token(a, t0));
        // Another address has its own bucket.
        assert!(limiter.try_acquire(b, t0));
        // One token per 20 minutes.
        assert!(!limiter.try_acquire(a, t0 + Duration::from_secs(19 * 60)));
        assert!(limiter.has_token(a, t0 + Duration::from_secs(20 * 60)));
        assert!(limiter.try_acquire(a, t0 + Duration::from_secs(20 * 60)));
        assert!(!limiter.try_acquire(a, t0 + Duration::from_secs(20 * 60)));
    }

    #[test]
    fn one_ipv6_network_shares_a_bucket() {
        let limiter = RateLimiter::new(1, HOUR);
        let t0 = Instant::now();
        assert!(limiter.try_acquire(Some(ip("2001:db8:1:2::1")), t0));
        assert!(!limiter.try_acquire(Some(ip("2001:db8:1:2:ffff::9")), t0));
        assert!(limiter.try_acquire(Some(ip("2001:db8:1:3::1")), t0));
    }

    #[test]
    fn zero_means_no_limit() {
        let limiter = RateLimiter::new(0, HOUR);
        let t0 = Instant::now();
        for _ in 0..1000 {
            assert!(limiter.try_acquire(None, t0));
        }
        assert_eq!(limiter.tracked(), 0);
    }

    #[test]
    fn full_buckets_are_removed_and_the_number_of_buckets_is_bounded() {
        let limiter = RateLimiter::new(2, HOUR);
        let t0 = Instant::now();
        for n in 0..10u8 {
            assert!(limiter.try_acquire(Some(IpAddr::from([198, 51, 100, n])), t0));
        }
        assert_eq!(limiter.tracked(), 10);
        // After a full refill the buckets are removed at the next request.
        limiter.has_token(None, t0 + HOUR);
        assert_eq!(limiter.tracked(), 1);

        // Past the bound a new address replaces the bucket updated longest ago, and
        // has a bucket of its own.
        let limiter = RateLimiter::new(1, HOUR);
        let first = IpAddr::from(0u32.to_be_bytes());
        {
            let mut buckets = limiter.buckets.lock().unwrap();
            for n in 0..MAX_TRACKED_ADDRESSES as u32 {
                let key = Some(IpAddr::from(n.to_be_bytes()));
                // The first address was updated longest ago.
                let updated = if n == 0 {
                    t0
                } else {
                    t0 + Duration::from_secs(1)
                };
                buckets.by_address.insert(
                    key,
                    Bucket {
                        tokens: 0.0,
                        updated,
                    },
                );
                buckets.by_update.insert((updated, key));
            }
        }
        let now = t0 + Duration::from_secs(2);
        let (a, b) = (Some(ip("198.51.100.1")), Some(ip("198.51.100.2")));
        assert!(limiter.try_acquire(a, now));
        assert!(
            !limiter.try_acquire(a, now),
            "the new address has its own limit"
        );
        assert!(
            limiter.try_acquire(b, now),
            "another new address is not limited by it"
        );
        assert!(!limiter.try_acquire(b, now));
        assert_eq!(limiter.tracked(), MAX_TRACKED_ADDRESSES);
        // The two oldest buckets were replaced; a tracked address keeps its limit.
        assert!(limiter.has_token(Some(first), now));
        assert!(!limiter.has_token(Some(IpAddr::from(7u32.to_be_bytes())), now));
        let buckets = limiter.buckets.lock().unwrap();
        assert_eq!(buckets.by_update.len(), buckets.by_address.len());
    }
}
