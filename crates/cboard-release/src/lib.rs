//! The latest published cboard release, and whether a version is older than it. `cboard brief`
//! and the desktop app's update check both read it from here. [`update`] downloads it.

pub mod update;

use std::time::Duration;

use regex::Regex;
use semver::Version;
use serde_json::Value;

pub const RELEASE_URL: &str = "https://api.github.com/repos/codyn06/cboard/releases/latest";

/// True when version `a` comes before `b`. A pre-release comes before its release, so `0.4.0-rc.1`
/// is behind `0.4.0` but ahead of `0.3.0`. Never true when either is not a version.
pub fn is_older(a: &str, b: &str) -> bool {
    match (Version::parse(a), Version::parse(b)) {
        (Ok(a), Ok(b)) => a.cmp_precedence(&b).is_lt(),
        _ => false,
    }
}

/// The version of a Rust release tag (`v1.2.3`) only. Legacy `cboard-v*` npm-era tags, `desktop-v1`
/// and pre-releases are not offered as an update, so they yield None.
fn release_version(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix('v')?;
    let re = Regex::new(r"^\d+\.\d+\.\d+$").ok()?;
    re.is_match(version).then_some(version)
}

/// Asks `url` (GitHub's `releases/latest`) for the latest release version; None on any failure.
pub async fn fetch_latest(
    client: &reqwest::Client,
    url: &str,
    timeout: Duration,
) -> Option<String> {
    let res = client
        .get(url)
        // GitHub rejects requests without a User-Agent.
        .header("User-Agent", concat!("cboard/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .timeout(timeout)
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let body: Value = res.json().await.ok()?;
    Some(release_version(body.get("tag_name")?.as_str()?)?.to_string())
}
