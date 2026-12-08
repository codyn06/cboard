//! Small JavaScript-semantics helpers, so interpolated values print as the JS kit printed them.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// `String(value)` for a JSON value (`undefined` when absent).
pub fn js_str(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => js_number_text(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| match v {
                Value::Null => String::new(),
                other => js_str(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// A number as JS prints it (integers without a fraction).
pub fn js_number_text(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// `Number(value)`: NaN for anything that is not number-like.
pub fn js_number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Null) => 0.0,
        _ => f64::NAN,
    }
}

/// `typeof value === "string" && value.trim() ? value.trim() : undefined`.
pub fn trimmed(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// `path.resolve(start)`: absolute and lexically normalised.
pub fn resolve(start: &Path) -> PathBuf {
    let absolute = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(start)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Parses a `.env` file like Node's `loadEnvFile`: `KEY=VALUE` lines, `export` prefix, `#` comments,
/// single, double and backtick quotes (double quotes expand `\n`).
pub fn parse_dotenv(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for raw in text.replace("\r\n", "\n").lines() {
        let line = raw.trim();
        let line = line.strip_prefix("export ").map_or(line, str::trim_start);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            continue;
        }
        let value = value.trim();
        let quote = value
            .chars()
            .next()
            .filter(|c| ['"', '\'', '`'].contains(c));
        let parsed = match quote.and_then(|q| value[1..].find(q).map(|end| (q, end))) {
            Some((q, end)) => {
                let inner = &value[1..1 + end];
                if q == '"' {
                    inner.replace("\\n", "\n")
                } else {
                    inner.to_string()
                }
            }
            None => value
                .split(" #")
                .next()
                .unwrap_or_default()
                .trim()
                .to_string(),
        };
        out.push((key.to_string(), parsed));
    }
    out
}

pub type EnvFn = dyn Fn(&str) -> Option<String> + Sync;

/// An environment lookup: the process environment first, then `<root>/.env` (like Node's
/// `loadEnvFile`, which never overrides a set variable). A `.env` file is inside the repository, so
/// it cannot widen trust: CBOARD_TRUSTED_SERVERS is ignored there and CBOARD_GRAPH_URL only counts
/// when it names a local server.
pub fn dotenv_env(root: &Path) -> Box<EnvFn> {
    let mut overlay: HashMap<String, String> = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(root.join(".env")) {
        for (key, value) in parse_dotenv(&text) {
            let allowed = match key.as_str() {
                "CBOARD_TRUSTED_SERVERS" => false,
                "CBOARD_GRAPH_URL" => reqwest::Url::parse(value.trim())
                    .is_ok_and(|u| matches!(u.host_str(), Some("127.0.0.1" | "localhost"))),
                _ => true,
            };
            if allowed {
                overlay.entry(key).or_insert(value);
            }
        }
    }
    Box::new(move |name| {
        if std::env::var_os(name).is_some() {
            std::env::var(name).ok()
        } else {
            overlay.get(name).cloned()
        }
    })
}
