//! Compares this binary's version with the latest published GitHub release of cboard. Cached once
//! a day under `<root>/.cboard`; silent (None) on any failure so a headless `cboard brief` never
//! breaks. The cache file (`latest-version.json`: `{"version","checkedAt","source":"github"}`) is
//! gitignored in connected repos; a cache without `source == "github"` predates this check and is stale.

use std::path::Path;
use std::time::Duration;

use cboard_release::fetch_latest;
pub use cboard_release::{is_older, RELEASE_URL};
use serde_json::Value;

use super::mcp::http_client;

const CACHE_SOURCE: &str = "github";
pub const CACHE_FILE: &str = "latest-version.json";
const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const FETCH_TIMEOUT: Duration = Duration::from_millis(1500);

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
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
    let url = release_url.unwrap_or(RELEASE_URL);
    let version = fetch_latest(&http_client(), url, FETCH_TIMEOUT).await?;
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
