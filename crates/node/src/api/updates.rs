//! Whether a newer version of the client is out: the version of the project's latest
//! release on GitHub, the user's choice whether to ask for it, and the version whose
//! notice they put off. The client decides when to ask.

use super::servers::get_json;
use crate::error::CmdResult;
use crate::preferences;
use crate::state::AppState;
use serde::Deserialize;
use std::fmt;
use std::sync::Arc;

/// A release's version, compared part by part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u32,
    minor: u32,
    patch: u32,
}

impl Version {
    /// Read `1.2.3` or the tag `v1.2.3`. Anything else, such as a pre-release, is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut part = || {
            parts
                .next()
                .filter(|part| part.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|part| part.parse().ok())
        };
        let version = Self {
            major: part()?,
            minor: part()?,
            patch: part()?,
        };
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The part of GitHub's description of a release that is read.
#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

/// Ask `url`, GitHub's address of a project's latest release (which is never a draft or a
/// pre-release), for its version. The request holds nothing about the user.
pub async fn latest_release(state: &Arc<AppState>, url: &str) -> CmdResult<Version> {
    let release: Release = get_json(&state.http_client, url.to_string(), "release request").await?;
    Version::parse(&release.tag_name)
        .ok_or_else(|| "the latest release is not named after a version".into())
}

/// Whether the client asks for newer versions. On unless the user turned it off.
pub async fn get_check_for_updates(state: &Arc<AppState>) -> CmdResult<bool> {
    let stored = state
        .storage
        .get_preference(preferences::CHECK_FOR_UPDATES)
        .await?;
    Ok(stored.is_none_or(|value| value != "0"))
}

pub async fn set_check_for_updates(state: &Arc<AppState>, enabled: bool) -> CmdResult<()> {
    state
        .storage
        .set_bool_preference(preferences::CHECK_FOR_UPDATES, enabled)
        .await
}

/// The version whose notice the user put off, which is not shown again.
pub async fn get_dismissed_update(state: &Arc<AppState>) -> CmdResult<Option<Version>> {
    let stored = state
        .storage
        .get_preference(preferences::DISMISSED_UPDATE)
        .await?;
    Ok(stored.as_deref().and_then(Version::parse))
}

pub async fn set_dismissed_update(state: &Arc<AppState>, version: Version) -> CmdResult<()> {
    state
        .storage
        .set_preference(preferences::DISMISSED_UPDATE, &version.to_string())
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_and_compared_by_number() {
        let version = |text: &str| Version::parse(text).expect(text);
        assert_eq!(version("v0.3.1").to_string(), "0.3.1");
        assert_eq!(version("0.3.1"), version("v0.3.1"));
        assert!(version("0.3.10") > version("0.3.9"));
        assert!(version("0.10.0") > version("0.9.9"));
        assert!(version("1.0.0") > version("0.99.99"));
        for other in [
            "",
            "v",
            "0.3",
            "0.3.1.2",
            "0.3.x",
            "0.3.1-rc1",
            "0.3.+1",
            "0..1",
            "vv0.3.1",
            "0.3.99999999999",
        ] {
            assert_eq!(Version::parse(other), None, "{other}");
        }
    }
}
