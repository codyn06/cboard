//! Compares the kit version with the npm `latest` of @codyn06/cboard. Cached once a day in the
//! kit directory; silent (None) on any failure. Port of `scripts/cboard-kit/drift.js`.
//! The cache file (`latest-version.json`: `{"version","checkedAt"}`) is read by other tools.

use std::path::Path;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use super::mcp::http_client;

pub const REGISTRY_URL: &str = "https://registry.npmjs.org/@codyn06%2fcboard/latest";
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

/// The npm latest version, from today's cache or the registry; None on any failure.
/// `registry_url` and `now` (ms) are injectable for tests.
pub async fn latest_version(
    dir: &Path,
    registry_url: Option<&str>,
    now: Option<f64>,
) -> Option<String> {
    let now = now.unwrap_or_else(now_ms);
    let file = dir.join(CACHE_FILE);
    if let Some(cached) = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        if let (Some(version), Some(checked)) = (
            cached.get("version").and_then(Value::as_str),
            cached.get("checkedAt").and_then(Value::as_f64),
        ) {
            if now - checked < DAY_MS {
                return Some(version.to_string());
            }
        }
    }
    let res = http_client()
        .get(registry_url.unwrap_or(REGISTRY_URL))
        .timeout(FETCH_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let body: Value = res.json().await.ok()?;
    let version = body.get("version")?.as_str()?.to_string();
    // A read-only kit directory just means no cache.
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(
            &file,
            format!(
                "{{\"version\":{},\"checkedAt\":{}}}",
                Value::String(version.clone()),
                super::util::js_number_text(now)
            ),
        );
    }
    Some(version)
}

/// One line when the kit is older than npm latest; empty otherwise.
pub fn drift_line(kit: Option<&str>, latest: Option<&str>) -> String {
    match (kit, latest) {
        (Some(kit), Some(latest))
            if !kit.is_empty() && !latest.is_empty() && is_older(kit, latest) =>
        {
            format!(
                "cboard kit {kit} is behind npm latest {latest}: run `npx @codyn06/cboard@latest connect` to update."
            )
        }
        _ => String::new(),
    }
}
