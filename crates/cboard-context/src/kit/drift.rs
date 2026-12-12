//! Compares this binary's version with the latest published GitHub release of cboard. Cached once
//! a day under `<root>/.cboard`; silent (None) on any failure so a headless `cboard brief` never
//! breaks. The cache file (`latest-version.json`: `{"version","checkedAt","source":"github"}`) is
//! gitignored in connected repos; a cache without `source == "github"` predates this check and is stale.

use std::path::Path;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use super::mcp::http_client;

pub const RELEASE_URL: &str = "https://api.github.com/repos/codyn06/cboard/releases/latest";
const CACHE_SOURCE: &str = "github";
pub const CACHE_FILE: &str = "latest-version.json";
const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const FETCH_TIMEOUT: Duration = Duration::from_millis(1500);

fn parse(version: &str) -> Vec<f64> {
    Regex::new(r"^\d+\.\d+\.\d+")
        .ok()
        .and_then(|re| re.find(version).map(|m| m.as_str().to_string()))
        .unwrap_or_default()
        .split('.')
        .map(|part| part.parse::<f64>().unwrap_or(0.0))
        .collect()
}

/// True when version `a` is older than `b` (plain major.minor.patch comparison).
pub fn is_older(a: &str, b: &str) -> bool {
    let (x, y) = (parse(a), parse(b));
    if x.len() != 3 || y.len() != 3 {
        return false;
    }
    for i in 0..3 {
        if x[i] != y[i] {
            return x[i] < y[i];
        }
    }
    false
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

/// The version of a Rust release tag (`v1.2.3`) only. Legacy `cboard-v*` npm-era tags, `desktop-v1`
/// and pre-release suffixes are not comparable, so they yield None.
fn release_version(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix('v')?;
    let re = Regex::new(r"^\d+\.\d+\.\d+$").ok()?;
    re.is_match(version).then_some(version)
}

/// The latest release version, from today's cache or GitHub `releases/latest`; None on any failure.
/// `release_url` and `now` (ms) are injectable for tests.
pub async fn latest_version(
    dir: &Path,
    release_url: Option<&str>,
    now: Option<f64>,
) -> Option<String> {
    let now = now.unwrap_or_else(now_ms);
    let file = dir.join(CACHE_FILE);
    if let Some(cached) = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        if let (Some(version), Some(checked), Some(CACHE_SOURCE)) = (
            cached.get("version").and_then(Value::as_str),
            cached.get("checkedAt").and_then(Value::as_f64),
            cached.get("source").and_then(Value::as_str),
        ) {
            if now - checked < DAY_MS {
                return Some(version.to_string());
            }
        }
    }
    let res = http_client()
        .get(release_url.unwrap_or(RELEASE_URL))
        // GitHub rejects requests without a User-Agent.
        .header("User-Agent", concat!("cboard/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .timeout(FETCH_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let body: Value = res.json().await.ok()?;
    let version = release_version(body.get("tag_name")?.as_str()?)?.to_string();
    // A read-only directory just means no cache.
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(
            &file,
            format!(
                "{{\"version\":{},\"checkedAt\":{},\"source\":\"{CACHE_SOURCE}\"}}",
                Value::String(version.clone()),
                super::util::js_number_text(now)
            ),
        );
    }
    Some(version)
}

/// One line when this binary is older than the latest release; empty otherwise.
pub fn drift_line(current: Option<&str>, latest: Option<&str>) -> String {
    match (current, latest) {
        (Some(current), Some(latest))
            if !current.is_empty() && !latest.is_empty() && is_older(current, latest) =>
        {
            format!(
                "cboard {current} is behind the latest release {latest}: update cboard, then rerun `cboard connect`."
            )
        }
        _ => String::new(),
    }
}
