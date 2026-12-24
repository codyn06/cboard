//! `properties.deadEnd`: an approach that failed, tagged with the repo paths it concerns (D-13:
//! read by rule, never inferred). Pure.

use serde::Serialize;
use serde_json::{Map, Value};

/// The reserved node property.
pub const KEY: &str = "deadEnd";
pub const MAX_PATHS: usize = 20;
pub const MAX_PATH: usize = 1024;
pub const MAX_REASON: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeadEnd {
    /// Repo files, or directories when they end in `/`.
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A `deadEnd` value of the wrong shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

/// INV: `Ok(None)` without the key, `Err` when its value is malformed. Reads treat a malformed
/// value (stored before the key was reserved) as no dead end.
pub fn parse(properties: &Map<String, Value>) -> Result<Option<DeadEnd>, Malformed> {
    let Some(tag) = properties.get(KEY) else {
        return Ok(None);
    };
    let tag = tag.as_object().ok_or(Malformed)?;
    if tag.keys().any(|k| k != "paths" && k != "reason") {
        return Err(Malformed);
    }
    let paths = tag
        .get("paths")
        .and_then(Value::as_array)
        .ok_or(Malformed)?;
    if !(1..=MAX_PATHS).contains(&paths.len()) {
        return Err(Malformed);
    }
    let paths = paths
        .iter()
        .map(|p| p.as_str().filter(|p| is_repo_path(p)).map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or(Malformed)?;
    let reason = match tag.get("reason") {
        None => None,
        Some(Value::String(r)) if (1..=MAX_REASON).contains(&r.encode_utf16().count()) => {
            Some(r.clone())
        }
        Some(_) => return Err(Malformed),
    };
    Ok(Some(DeadEnd { paths, reason }))
}

/// A repo-relative `/` path without globs; `[` and `{` occur in real file names and are literal.
fn is_repo_path(path: &str) -> bool {
    let drive = path.as_bytes().get(1) == Some(&b':');
    let file = path.strip_suffix('/').unwrap_or(path);
    path.encode_utf16().count() <= MAX_PATH
        && !drive
        && !path.contains(|c: char| matches!(c, '\\' | '*' | '?') || c.is_control())
        && file.split('/').all(|s| !matches!(s, "" | "." | ".."))
}

impl DeadEnd {
    /// INV: case-sensitive; an equal file path, or a path below a tag that ends in `/`.
    pub fn covers(&self, path: &str) -> bool {
        self.paths
            .iter()
            .any(|p| p == path || (p.ends_with('/') && path.starts_with(p.as_str())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(value: Value) -> Result<Option<DeadEnd>, Malformed> {
        parse(json!({ "deadEnd": value }).as_object().unwrap())
    }

    #[test]
    fn reads_paths_and_an_optional_reason() {
        assert_eq!(parse(&Map::new()), Ok(None));
        let d = read(json!({"paths": ["src/a.rs", "app/[id]/"], "reason": "r".repeat(300)}))
            .unwrap()
            .unwrap();
        assert_eq!(d.paths, ["src/a.rs", "app/[id]/"]);
        assert_eq!(d.reason.unwrap().len(), 300);
        let many: Vec<String> = (0..20).map(|i| format!("f{i}")).collect();
        assert_eq!(read(json!({ "paths": many })).unwrap().unwrap().paths, many);
        assert!(read(json!({"paths": ["p".repeat(1024)]}))
            .unwrap()
            .is_some());
    }

    #[test]
    fn rejects_malformed_tags() {
        for bad in [
            json!(null),
            json!(true),
            json!("src/a.rs"),
            json!({}),
            json!({"paths": []}),
            json!({"paths": "src/a.rs"}),
            json!({"paths": [1]}),
            json!({"paths": vec!["a"; 21]}),
            json!({"paths": ["p".repeat(1025)]}),
            json!({"paths": ["a"], "reason": ""}),
            json!({"paths": ["a"], "reason": null}),
            json!({"paths": ["a"], "reason": "r".repeat(301)}),
            json!({"paths": ["a"], "extra": 1}),
        ] {
            assert_eq!(read(bad.clone()), Err(Malformed), "{bad}");
        }
        for path in [
            "", "/", "/etc/a", "C:/a", "c:a", "a\\b", "../a", "a/../b", "a/..", "./a", "a/./b",
            "a//b", "a//", "src/*.rs", "src/?.rs", "a\nb",
        ] {
            assert_eq!(
                read(json!({"paths": ["ok", path]})),
                Err(Malformed),
                "{path:?}"
            );
        }
    }

    #[test]
    fn covers_exact_files_and_directories_only() {
        let d = DeadEnd {
            paths: vec!["src/a.rs".into(), "lib/".into(), "doc".into()],
            reason: None,
        };
        for path in ["src/a.rs", "lib/x.rs", "lib/deep/y.rs", "lib/", "doc"] {
            assert!(d.covers(path), "{path}");
        }
        for path in [
            "src/a.rs2",
            "src/A.rs",
            "src",
            "lib",
            "library/x",
            "doc/a.md",
            "",
        ] {
            assert!(!d.covers(path), "{path}");
        }
    }
}
