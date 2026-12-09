//! GitHub access (gh first, GITHUB_TOKEN fallback), subprocess timeouts, token hygiene and the
//! `issues sync` entry point. No network beyond 127.0.0.1 mocks; gh is a stub script or absent.

mod api_support;
mod common;
mod docs_support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use api_support::{serve, Resp, TOKEN};
use cboard_context::api::reconcile;
use cboard_context::cache::{FileHeadStore, HeadStore};
use cboard_context::extract::{extract, CodeConfig};
use cboard_context::issues::{
    issues_sync, run_issues_sync, ClosingPr, ClosingPrRequest, ClosingPrSource, GithubIssue,
    GithubSource, IssueRequest, IssueSource, IssueState, SyncError,
};
use docs_support::{code_graph, fixed};
use serde_json::{json, Value};

const NO_ACCESS: &str =
    "Cannot read GitHub issues: install and authenticate the gh CLI (gh auth login) or set GITHUB_TOKEN";

fn request(state: IssueState, limit: Option<usize>) -> IssueRequest {
    IssueRequest {
        owner: "acme".into(),
        name: "widgets".into(),
        state,
        limit,
    }
}

fn closing_request() -> ClosingPrRequest {
    ClosingPrRequest {
        owner: "acme".into(),
        name: "widgets".into(),
        issue: 5,
        file_limit: 50,
    }
}

fn missing_gh(dir: &Path) -> PathBuf {
    dir.join("no-such-gh-program")
}

fn source(gh: PathBuf, token: Option<&str>, api_base: &str) -> GithubSource {
    GithubSource {
        gh_program: gh,
        token: token.map(String::from),
        api_base: api_base.into(),
        timeout: Duration::from_secs(30),
    }
}

/// A stub gh: prints its stdout, then exits with `code`; or sleeps for a long time first.
#[cfg(windows)]
fn stub(dir: &Path, name: &str, stdout: &str, code: i32, sleep: bool) -> PathBuf {
    let path = dir.join(format!("{name}.cmd"));
    let mut body = String::from("@echo off\r\n");
    if sleep {
        body.push_str("ping -n 4 127.0.0.1 >nul\r\n");
    }
    for line in stdout.lines() {
        body.push_str(&format!("echo {line}\r\n"));
    }
    body.push_str(&format!("exit /b {code}\r\n"));
    std::fs::write(&path, body).unwrap();
    path
}

#[cfg(not(windows))]
fn stub(dir: &Path, name: &str, stdout: &str, code: i32, sleep: bool) -> PathBuf {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let path = dir.join(name);
    let mut body = String::from("#!/bin/sh\n");
    if sleep {
        body.push_str("sleep 3\n");
    }
    for line in stdout.lines() {
        body.push_str(&format!("echo '{line}'\n"));
    }
    body.push_str(&format!("exit {code}\n"));
    // A short-lived sh writes and chmods the script, so this process never holds a writable fd
    // to it. With fs::write, a test thread forking at that moment kept a copy of the fd open, and
    // running the stub then failed with ETXTBSY ("Text file busy"); see #278.
    let mut child = Command::new("sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // A write error (sh died early) is reported by the status check below, with sh's stderr.
    let _ = stdin.write_all(body.as_bytes());
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "writing stub {path:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    path
}

#[tokio::test]
async fn without_gh_or_a_token_both_sources_fail_with_a_clear_message() {
    let dir = tempfile::tempdir().unwrap();
    let s = source(missing_gh(dir.path()), None, "http://127.0.0.1:9");
    let err = s.issues(request(IssueState::All, None)).await.unwrap_err();
    assert_eq!(err.to_string(), NO_ACCESS);
    let err = s.closing_prs(closing_request()).await.unwrap_err();
    assert_eq!(err.to_string(), NO_ACCESS);
}

#[tokio::test]
async fn from_env_trims_the_token_and_ignores_an_empty_one() {
    let with = |value: &'static str| {
        GithubSource::from_env(&move |name: &str| {
            (name == "GITHUB_TOKEN").then(|| value.to_string())
        })
    };
    assert_eq!(with("  tok\n").token.as_deref(), Some("tok"));
    assert_eq!(with("   ").token, None);
    assert_eq!(GithubSource::from_env(&|_| None).token, None);
    let rendered = format!("{:?}", with("super-secret"));
    assert!(
        !rendered.contains("super-secret") && rendered.contains("redacted"),
        "{rendered}"
    );
}

#[tokio::test]
async fn gh_output_is_used_when_gh_succeeds_without_touching_the_network() {
    let dir = tempfile::tempdir().unwrap();
    let gh = stub(
        dir.path(),
        "gh-ok",
        r#"{"number":1,"title":"A","state":"open","html_url":"u1","labels":[{"name":"bug"}]}
{"number":2,"title":"B","state":"closed","html_url":"u2","state_reason":"not_planned"}"#,
        0,
        false,
    );
    // Anything that reached this address would fail the test: nothing listens on port 9.
    let s = source(gh, Some("tok"), "http://127.0.0.1:9");
    let issues = s.issues(request(IssueState::All, None)).await.unwrap();
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[1].state_reason.as_deref(), Some("not_planned"));
    assert_eq!(issues[0].number, 1);
}

#[tokio::test]
async fn gh_closing_pr_output_is_parsed() {
    let dir = tempfile::tempdir().unwrap();
    let data = r#"{"data":{"repository":{"issue":{"closedByPullRequestsReferences":{"nodes":[null,{"number":9,"merged":true,"changedFiles":2,"files":{"nodes":[{"path":"a.ts"},{"path":"b.ts"}]}}]}}}}}"#;
    let gh = stub(dir.path(), "gh-graphql", data, 0, false);
    let s = source(gh, None, "http://127.0.0.1:9");
    let prs = s.closing_prs(closing_request()).await.unwrap();
    assert_eq!(
        prs,
        [ClosingPr {
            number: 9,
            merged: true,
            changed_files: 2,
            files: vec!["a.ts".into(), "b.ts".into()]
        }]
    );
}

#[tokio::test]
async fn falls_back_to_the_token_over_http_when_gh_fails_paginating_and_never_leaks_it() {
    let dir = tempfile::tempdir().unwrap();
    let gh = stub(dir.path(), "gh-fail", "", 1, false);
    let page = |from: u64, n: u64| -> Vec<Value> {
        (from..from + n)
            .map(|i| json!({"number": i, "title": "t", "state": "open", "html_url": "u"}))
            .collect()
    };
    let mock = serve(move |req| {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some(&*format!("Bearer {TOKEN}"))
        );
        assert_eq!(
            req.headers.get("user-agent").map(String::as_str),
            Some("cboard")
        );
        match req.query().get("page").map(String::as_str) {
            Some("1") => Resp::json(200, Value::Array(page(1, 100))),
            _ => Resp::json(200, Value::Array(page(101, 5))),
        }
    })
    .await;
    let s = source(gh, Some(TOKEN), &mock.url);
    let issues = s.issues(request(IssueState::Open, None)).await.unwrap();
    assert_eq!(issues.len(), 105);
    let seen = mock.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0].uri,
        "/repos/acme/widgets/issues?state=open&per_page=100&page=1"
    );
    // --limit stops paging early (pull requests are dropped later, so it reads limit * 4).
    let again = s.issues(request(IssueState::All, Some(20))).await.unwrap();
    assert_eq!(again.len(), 100);
    assert_eq!(mock.seen().len(), 3);
}

#[tokio::test]
async fn http_errors_name_the_status_but_not_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let mock = serve(|_| Resp::status(403)).await;
    let s = source(missing_gh(dir.path()), Some(TOKEN), &mock.url);
    let err = s
        .issues(request(IssueState::All, None))
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "GitHub API 403 for repos/acme/widgets/issues?state=all&per_page=100"
    );
    let err = s
        .closing_prs(closing_request())
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(err, "GitHub API 403 for graphql");
    // A closed port: a transport error that carries neither the token nor a URL with credentials.
    let dead = source(missing_gh(dir.path()), Some(TOKEN), "http://127.0.0.1:1");
    let err = dead
        .issues(request(IssueState::All, None))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        !err.contains(TOKEN) && err.starts_with("GitHub request failed"),
        "{err}"
    );
}

#[tokio::test]
async fn graphql_fallback_posts_the_query_with_the_token_and_parses_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mock = serve(|req| {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path(), "/graphql");
        assert_eq!(req.headers.get("authorization").map(String::as_str), Some(&*format!("Bearer {TOKEN}")));
        let body = req.json();
        assert_eq!(body["variables"], json!({"owner": "acme", "name": "widgets", "n": 5, "files": 50}));
        assert!(body["query"].as_str().unwrap().contains("closedByPullRequestsReferences"));
        Resp::json(
            200,
            json!({"data": {"repository": {"issue": {"closedByPullRequestsReferences": {"nodes": [
                {"number": 3, "merged": false, "changedFiles": 1, "files": {"nodes": [{"path": "x.ts"}]}}
            ]}}}}}),
        )
    })
    .await;
    let s = source(missing_gh(dir.path()), Some(TOKEN), &mock.url);
    let prs = s.closing_prs(closing_request()).await.unwrap();
    assert_eq!(
        prs,
        [ClosingPr {
            number: 3,
            merged: false,
            changed_files: 1,
            files: vec!["x.ts".into()]
        }]
    );
}

#[tokio::test]
async fn a_hanging_gh_is_killed_after_the_timeout_and_the_token_path_takes_over() {
    let dir = tempfile::tempdir().unwrap();
    let gh = stub(dir.path(), "gh-hang", "", 0, true);
    let mock = serve(|_| {
        Resp::json(
            200,
            json!([{"number": 1, "title": "t", "state": "open", "html_url": "u"}]),
        )
    })
    .await;
    let s = GithubSource {
        timeout: Duration::from_millis(400),
        ..source(gh.clone(), Some(TOKEN), &mock.url)
    };
    let started = Instant::now();
    let issues = s.issues(request(IssueState::All, None)).await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(issues.len(), 1);
    assert_eq!(mock.seen().len(), 1);
    // With no token a hang is the same clear error.
    let s = GithubSource { token: None, ..s };
    let err = s.issues(request(IssueState::All, None)).await.unwrap_err();
    assert_eq!(err.to_string(), NO_ACCESS);
}

// --- the entry point -----------------------------------------------------------------------------

fn env(name: &str) -> Option<String> {
    (name == "CBOARD_PAT").then(|| TOKEN.to_string())
}

fn argv(root: &Path, url: &str, extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = [
        "--repo",
        root.to_str().unwrap(),
        "--project",
        api_support::PROJECT,
        "--server",
        url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.extend(extra.iter().map(|s| s.to_string()));
    v
}

fn closed_issue(n: u64) -> GithubIssue {
    docs_support::closed(n)
}

async fn synced_repo() -> (tempfile::TempDir, docs_support::Graph) {
    let root = common::repo(
        Some("https://github.com/acme/widgets.git"),
        common::text_files(&[("a.ts", "export const a = 1;\n")]),
    );
    let g = docs_support::graph().await;
    let code = extract(root.path(), "HEAD", &CodeConfig::default()).unwrap();
    reconcile(
        &g.api(),
        &code.snapshot,
        &code.namespace,
        true,
        &Default::default(),
        &Default::default(),
    )
    .await
    .unwrap();
    (root, g)
}

#[tokio::test]
async fn issues_sync_mirrors_links_and_prints_the_json_result() {
    let (root, g) = synced_repo().await;
    let cache = tempfile::tempdir().unwrap();
    let heads: Arc<dyn HeadStore> = Arc::new(FileHeadStore::new(cache.path()));
    let closing = |_r: ClosingPrRequest| async {
        Ok::<_, SyncError>(vec![ClosingPr {
            number: 1,
            merged: true,
            changed_files: 1,
            files: vec!["a.ts".into()],
        }])
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    issues_sync(
        &argv(root.path(), &g.mock.url, &["--state", "all"]),
        &env,
        &fixed(vec![closed_issue(1), docs_support::issue(2)]),
        &closing,
        heads.clone(),
        &mut out,
        &mut err,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    let parsed: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(parsed["issues"], 2);
    assert_eq!(parsed["links"], 1);
    assert_eq!(parsed["linkRequests"], 1);
    assert_eq!(parsed["linkFailures"], 0);
    assert!(
        text.starts_with(r#"{"issues":2,"contributions":"#),
        "{text}"
    );
    assert!(
        text.trim_end()
            .ends_with(r#""linkRequests":1,"linkFailures":0,"linkContributions":1}"#),
        "{text}"
    );
    assert!(!text.contains(TOKEN) && err.is_empty());
    assert_eq!(g.active_edges("implements").len(), 1);

    // The issue-to-code cache lives in the head store, keyed like the JS one.
    assert!(heads
        .get("issue-prs|https://github.com/acme/widgets.git")
        .is_some());
    let mut again = Vec::new();
    issues_sync(
        &argv(root.path(), &g.mock.url, &[]),
        &env,
        &fixed(vec![closed_issue(1), docs_support::issue(2)]),
        &closing,
        heads,
        &mut again,
        &mut err,
    )
    .await
    .unwrap();
    let parsed: Value = serde_json::from_slice(&again).unwrap();
    assert_eq!(
        (
            parsed["contributions"].clone(),
            parsed["linkRequests"].clone()
        ),
        (json!(0), json!(0))
    );
}

#[tokio::test]
async fn issues_sync_reports_errors_without_the_token() {
    let (root, g) = synced_repo().await;
    let cache = tempfile::tempdir().unwrap();
    let heads: Arc<dyn HeadStore> = Arc::new(FileHeadStore::new(cache.path()));
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let closing = |_r: ClosingPrRequest| async { Ok::<_, SyncError>(vec![]) };
    let no_github =
        |_r: IssueRequest| async { Err::<Vec<GithubIssue>, _>(SyncError(NO_ACCESS.into())) };
    let e = issues_sync(
        &argv(root.path(), &g.mock.url, &[]),
        &env,
        &no_github,
        &closing,
        heads.clone(),
        &mut out,
        &mut err,
    )
    .await
    .unwrap_err();
    assert_eq!(e.to_string(), NO_ACCESS);

    let unauthorized = docs_support::graph_status(401).await;
    let e = issues_sync(
        &argv(root.path(), &unauthorized.mock.url, &[]),
        &env,
        &fixed(vec![]),
        &closing,
        heads.clone(),
        &mut out,
        &mut err,
    )
    .await
    .unwrap_err()
    .to_string();
    // A loopback server that answers 401 is not the tokenless local server: say so, never the token.
    assert!(
        !e.contains(TOKEN) && e.contains("requires authentication"),
        "{e}"
    );

    let e = issues_sync(
        &["--limit".into(), "0".into()],
        &env,
        &fixed(vec![]),
        &closing,
        heads.clone(),
        &mut out,
        &mut err,
    )
    .await
    .unwrap_err();
    assert_eq!(e.to_string(), "--limit must be a positive integer");
    // A repository with no GitHub origin cannot be mirrored.
    let local = common::repo(
        None,
        common::text_files(&[("a.ts", "export const a = 1;\n")]),
    );
    let e = issues_sync(
        &argv(local.path(), &g.mock.url, &[]),
        &env,
        &fixed(vec![]),
        &closing,
        heads,
        &mut out,
        &mut err,
    )
    .await
    .unwrap_err();
    assert!(
        e.to_string()
            .starts_with("The origin remote is not a GitHub repository: local:"),
        "{e}"
    );
    assert!(out.is_empty());
}

#[tokio::test]
async fn issues_sync_without_the_repository_node_says_to_run_the_code_sync() {
    let root = common::repo(
        Some("https://github.com/acme/widgets.git"),
        common::text_files(&[("a.ts", "export const a = 1;\n")]),
    );
    let g = code_graph(&[]).await; // a repository node of another namespace
    let cache = tempfile::tempdir().unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let closing = |_r: ClosingPrRequest| async { Ok::<_, SyncError>(vec![]) };
    let e = issues_sync(
        &argv(root.path(), &g.mock.url, &[]),
        &env,
        &fixed(vec![]),
        &closing,
        Arc::new(FileHeadStore::new(cache.path())),
        &mut out,
        &mut err,
    )
    .await
    .unwrap_err();
    assert_eq!(
        e.to_string(),
        "The repository node is missing from the graph; run `cboard sync` first"
    );
}

#[tokio::test]
async fn run_issues_sync_returns_one_on_invalid_arguments() {
    assert_eq!(
        run_issues_sync(&["--state".to_string(), "closed".to_string()]).await,
        1
    );
    assert_eq!(
        run_issues_sync(&["--wat".to_string(), "1".to_string()]).await,
        1
    );
}
