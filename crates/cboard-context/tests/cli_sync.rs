//! `cboard sync` end to end: a temporary git repository, a local mock server, no real network.
mod api_support;

use api_support::*;
use cboard_context::cli::sync;
use serde_json::{json, Value};
use std::process::Command;

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

#[tokio::test]
async fn sync_extracts_head_and_reconciles_with_the_configured_server() {
    let mock = serve(|req| {
        if req.path().ends_with("/mcp") {
            applied(&req.contribution())
        } else {
            Resp::json(
                200,
                json!({"nodes": [], "edges": [], "truncated": false, "revision": 1}),
            )
        }
    })
    .await;
    let repo = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("main.py"), "def hello():\n    return 1\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    let state = repo.path().join("state.json");
    let server = mock.url.clone();
    let cache_dir = cache.path().to_string_lossy().into_owned();
    let env = move |k: &str| match k {
        "CBOARD_PAT" => Some("cbp_test_token".to_owned()),
        "XDG_CACHE_HOME" => Some(cache_dir.clone()),
        _ => None,
    };
    let argv: Vec<String> = [
        "--project",
        PROJECT,
        "--server",
        &server,
        "--state",
        state.to_str().unwrap(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    sync(&argv, repo.path(), &env, &mut out, &mut err)
        .await
        .unwrap();
    let line: Value = serde_json::from_slice(&out).unwrap();
    assert!(line["nodes"].as_u64().unwrap() >= 2, "{line}");
    assert!(line["contributions"].as_u64().unwrap() >= 1, "{line}");
    assert_eq!(line["summary"]["files"]["python"], 1);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(written["project"], PROJECT);
    assert!(!String::from_utf8_lossy(&err).contains("cbp_test_token"));

    // A local server is tokenless: CBOARD_PAT is never sent, reads carry the session cookie, and
    // the open project is checked before each write.
    let seen = mock.seen();
    assert!(seen
        .iter()
        .all(|r| !r.headers.contains_key("authorization")));
    assert!(seen
        .iter()
        .filter(|r| r.path().contains("/v1/graph/"))
        .all(|r| r.headers.get("cookie").map(String::as_str) == Some(LOCAL_COOKIE)));
    assert!(!mock.tool_calls("whoami").is_empty());
    assert!(mock
        .tool_calls("submit_contribution")
        .iter()
        .all(|r| r.json().pointer("/params/arguments/project_id").is_none()));

    // No token anywhere still syncs locally.
    let cache_dir = cache.path().to_string_lossy().into_owned();
    let none = move |k: &str| (k == "XDG_CACHE_HOME").then(|| cache_dir.clone());
    sync(&argv, repo.path(), &none, &mut Vec::new(), &mut Vec::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn sync_from_subdirectory_extracts_full_repository_from_git_toplevel() {
    let mock = serve(|req| {
        if req.path().ends_with("/mcp") {
            applied(&req.contribution())
        } else {
            Resp::json(
                200,
                json!({"nodes": [], "edges": [], "truncated": false, "revision": 1}),
            )
        }
    })
    .await;

    let repo = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::create_dir_all(repo.path().join("pkg")).unwrap();
    std::fs::create_dir_all(repo.path().join("other")).unwrap();
    std::fs::write(repo.path().join("a.py"), "def fa():\n    return 1\n").unwrap();
    std::fs::write(repo.path().join("pkg/b.py"), "def fb():\n    return 2\n").unwrap();
    std::fs::write(repo.path().join("other/c.py"), "def fc():\n    return 3\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);

    let subdir = repo.path().join("pkg");
    let server = mock.url.clone();
    let cache_dir = cache.path().to_string_lossy().into_owned();
    let env = move |k: &str| (k == "XDG_CACHE_HOME").then(|| cache_dir.clone());
    let argv: Vec<String> = [
        "--repo",
        subdir.to_str().unwrap(),
        "--project",
        PROJECT,
        "--server",
        &server,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let (mut out, mut err) = (Vec::new(), Vec::new());
    sync(&argv, &subdir, &env, &mut out, &mut err)
        .await
        .unwrap();
    let line: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        line["summary"]["files"]["python"], 3,
        "all 3 repo files must be extracted when syncing from a subdirectory: {line}"
    );

    let file_paths: Vec<String> = mock
        .tool_calls("submit_contribution")
        .into_iter()
        .flat_map(|r| {
            r.contribution()["nodes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter(|n| n["type"] == "file")
        .filter_map(|n| n["provenance"][0]["path"].as_str().map(str::to_owned))
        .collect();
    for expected in ["a.py", "pkg/b.py", "other/c.py"] {
        assert!(
            file_paths.iter().any(|p| p == expected),
            "missing repo-root path {expected} in {file_paths:?}"
        );
    }
    assert!(
        !file_paths.iter().any(|p| p == "b.py"),
        "subdirectory-relative path b.py must not be emitted: {file_paths:?}"
    );
}
