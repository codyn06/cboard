//! Fixture repositories for the extractor tests (temporary git repos, never the real repo).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use cboard_context::extract::{extract, CodeConfig, Extracted};
use tempfile::TempDir;

/// Runs git in `root` with a fixed identity and no machine-specific commit behaviour.
pub fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

pub fn write_files<'a>(root: &Path, files: impl IntoIterator<Item = (&'a str, &'a [u8])>) {
    for (path, content) in files {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
}

/// A one-commit repository holding `files`, with `origin` set when given.
pub fn repo<'a>(
    origin: Option<&str>,
    files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("cboard-fixture-")
        .tempdir()
        .unwrap();
    git(dir.path(), &["init", "-q"]);
    if let Some(origin) = origin {
        git(dir.path(), &["remote", "add", "origin", origin]);
    }
    write_files(dir.path(), files);
    commit_all(dir.path(), "fixture");
    dir
}

pub fn commit_all(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", message]);
}

pub fn text_files<'a>(files: &'a [(&'a str, &'a str)]) -> Vec<(&'a str, &'a [u8])> {
    files.iter().map(|(p, c)| (*p, c.as_bytes())).collect()
}

pub fn run(root: &Path) -> Extracted {
    extract(root, "HEAD", &CodeConfig::default()).expect("extract")
}

/// Client key without its `code:<hash>:` namespace prefix.
pub fn node_path(key: &str) -> &str {
    let first = key.find(':').unwrap();
    let second = key[first + 1..].find(':').unwrap() + first + 1;
    &key[second + 1..]
}

/// `path#symbol -> (kind, exported)` of every symbol node.
pub fn symbols(result: &Extracted) -> BTreeMap<String, (String, bool)> {
    result
        .snapshot
        .nodes
        .iter()
        .filter(|n| n.node_type == "symbol")
        .map(|n| {
            (
                node_path(&n.client_key).to_string(),
                (
                    n.properties["kind"].as_str().unwrap().to_string(),
                    n.properties["exported"].as_bool().unwrap(),
                ),
            )
        })
        .collect()
}

/// Sorted `from -> to` import edges (duplicates kept).
pub fn imports(result: &Extracted) -> Vec<String> {
    let mut found: Vec<String> = result
        .snapshot
        .edges
        .iter()
        .filter(|e| e.edge_type == "imports")
        .map(|e| format!("{} -> {}", node_path(&e.from), node_path(&e.to)))
        .collect();
    found.sort();
    found
}

pub fn sorted(items: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

pub fn dedup(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}
