//! `cboard clean`.

mod kit_support;

use std::path::Path;

use cboard_context::kit::clean::{clean_in, parse_clean_args, run_clean, CleanArgs};
use kit_support::{env, repo, Mock, Resp, PROJECT};
use serde_json::{json, Value};

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Answers the clean route with `pages` in turn.
async fn paged(pages: Vec<Value>) -> Mock {
    let turn = std::sync::atomic::AtomicUsize::new(0);
    Mock::start(move |req| {
        if req.path == "/v1/session" {
            return Resp::json(200, json!({"csrf_token": "t"})).header("set-cookie", "s=1; Path=/");
        }
        let at = turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Resp::json(200, pages[at].clone())
    })
    .await
}

fn local_repo(url: &str) -> tempfile::TempDir {
    repo(Some(json!({"projectId": PROJECT, "server": url})))
}

async fn clean(dir: &Path, args: &[&str]) -> (Result<(), String>, String) {
    let mut out = Vec::new();
    let args = parse_clean_args(&argv(args)).unwrap();
    let done = clean_in(dir, &env(&[]), &args, &mut out).await;
    (done, String::from_utf8(out).unwrap())
}

fn pages() -> Vec<Value> {
    vec![
        json!({"check": "supersededActive", "revision": 4, "count": 2, "nextCursor": "4:1", "items": [
            {"id": "a", "revision": 2, "type": "decision", "status": "decided", "title": "Old\nchoice",
                "by": [{"id": "b", "type": "decision", "title": "New choice"}]}]}),
        json!({"check": "supersededActive", "revision": 4, "count": 2, "items": [
            {"id": "c", "revision": 1, "type": "task", "status": null, "title": "Gone", "files": ["src/x.rs"]}]}),
    ]
}

#[test]
fn parses_the_flags_and_refuses_the_rest() {
    for good in [
        &["--check", "orphans", "--format", "json"][..],
        &["--check=orphans", "--format=json"],
    ] {
        let got = parse_clean_args(&argv(good)).unwrap();
        assert_eq!(
            got,
            CleanArgs {
                check: Some("orphans".into()),
                json: true
            }
        );
    }
    for bad in [
        &["--apply"][..],
        &["orphans"],
        &["--check"],
        &["--check="],
        &["--check", "--format"],
        &["--format", "yaml"],
    ] {
        assert!(parse_clean_args(&argv(bad)).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn bad_arguments_exit_2() {
    assert_eq!(run_clean(&argv(&["--delete"])).await, 2);
}

#[tokio::test]
async fn lists_every_count_zeros_included() {
    let mock = paged(vec![
        json!({"revision": 1, "checks": {"orphans": 2, "tooThin": 0}}),
    ])
    .await;
    let dir = local_repo(&mock.url);
    let (done, out) = clean(dir.path(), &[]).await;
    assert_eq!(done, Ok(()));
    assert_eq!(
        out,
        "orphans: 2\ntooThin: 0\nChanges nothing. List one check with: cboard clean --check <NAME>\n"
    );
}

#[tokio::test]
async fn follows_the_pages_of_a_check_as_text_and_json() {
    let mock = paged(pages()).await;
    let dir = local_repo(&mock.url);
    let (done, out) = clean(dir.path(), &["--check", "supersededActive"]).await;
    assert_eq!(done, Ok(()));
    assert_eq!(
        out,
        "supersededActive: 2\n\
         a  revision 2  decision  decided  Old choice\n  by b  decision  New choice\n\
         c  revision 1  task  -  Gone\n  files src/x.rs\n"
    );
    assert_eq!(mock.requests().len(), 3);

    let mock = paged(pages()).await;
    let dir = local_repo(&mock.url);
    let (done, out) = clean(dir.path(), &["--check=supersededActive", "--format=json"]).await;
    assert_eq!(done, Ok(()));
    let got: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(got["items"].as_array().unwrap().len(), 2);
    assert!(got.get("nextCursor").is_none());
    assert_eq!(got["count"], 2);
}

#[tokio::test]
async fn prints_links_and_duplicates_with_both_nodes() {
    let pair =
        |id: &str| json!({"id": id, "revision": 1, "type": "task", "status": "todo", "title": id});
    let mock = paged(vec![json!({"items": [
        {"rule": "sameFile", "shared": "src/x.rs", "from": pair("a"), "to": pair("b")},
        {"nodes": [pair("c"), pair("d")]},
    ]})])
    .await;
    let dir = local_repo(&mock.url);
    let (done, out) = clean(dir.path(), &["--check", "missingLinks"]).await;
    assert_eq!(done, Ok(()));
    for want in [
        "sameFile: src/x.rs",
        "from a ",
        "to   b ",
        "c  revision 1",
        "d  revision 1",
    ] {
        assert!(out.contains(want), "{want}: {out}");
    }
}

#[tokio::test]
async fn a_server_error_or_a_missing_config_fails() {
    let mock = Mock::start(|req| {
        if req.path == "/v1/session" {
            return Resp::json(200, json!({"csrf_token": "t"}));
        }
        Resp::json(400, json!({"error": {"message": "Unknown check"}}))
    })
    .await;
    let dir = local_repo(&mock.url);
    let (done, out) = clean(dir.path(), &["--check", "nope"]).await;
    assert!(done.unwrap_err().contains("Unknown check"));
    assert!(out.is_empty());

    let dir = repo(None);
    let (done, _) = clean(dir.path(), &[]).await;
    assert!(done.unwrap_err().contains(".cboard.json"));
}
