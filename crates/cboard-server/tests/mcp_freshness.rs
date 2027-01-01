//! `query_graph` reports `sync_status` for a caller's `head_commit`.

mod common;

use common::{mcp::*, world::*};
use serde_json::{json, Value};
use std::process::Command;

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=T",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn commit(dir: &std::path::Path, message: &str) -> String {
    git(dir, &["commit", "--allow-empty", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

async fn status(w: &mut World, head: Option<&str>) -> Value {
    let args = head.map_or(json!({}), |h| json!({"head_commit": h}));
    let r = rpc(&mut w.app, None, call("query_graph", args)).await;
    data(&r)["sync_status"].clone()
}

#[tokio::test]
async fn query_graph_reports_fresh_stale_and_worktree_mismatch() {
    let repo = cboard_testdir::tempdir().unwrap();
    let dir = repo.path();
    git(dir, &["init", "-b", "main"]);
    let base = commit(dir, "base");
    let synced = commit(dir, "synced");
    let ahead = commit(dir, "ahead");
    git(dir, &["checkout", "-b", "other", &base]);
    let diverged = commit(dir, "diverged");

    let mut w = World::new().await;
    set_active(&mut w.app, Some(&w.p.clone())).await;
    // No repository node yet: nothing to compare with.
    assert_eq!(status(&mut w, Some(&synced)).await, Value::Null);

    let r = rpc(
        &mut w.app,
        None,
        call(
            "submit_contribution",
            json!({"contribution": {"contributionId": "repo-1", "nodes": [{
                "type": "repository", "title": "repo", "body": "",
                "provenance": [{"kind": "repo", "repo": "https://example.org/r", "commit": synced, "path": "a.rs", "startLine": 1, "endLine": 1}]
            }]}}),
        ),
    )
    .await;
    assert_eq!(data(&r)["status"], "applied", "{}", data(&r));

    assert_eq!(status(&mut w, Some(&synced)).await, "fresh");
    // Without a workspace root, a differing commit cannot be placed: stale.
    assert_eq!(status(&mut w, Some(&diverged)).await, "stale");
    assert_eq!(status(&mut w, None).await, Value::Null);
    assert_eq!(status(&mut w, Some("--upload-pack=x")).await, Value::Null);

    let uri = format!("/v1/projects/{}/workspace", w.p);
    let body = json!({"root": dir.to_str().unwrap()});
    let peer = "127.0.0.1:50000".parse().unwrap();
    let req = w.app.request_from("PUT", &uri, Some(&body), peer);
    let r = w.app.send(req).await;
    assert_eq!(r.status, 200, "{}", r.json());
    assert_eq!(status(&mut w, Some(&ahead)).await, "stale");
    assert_eq!(status(&mut w, Some(&diverged)).await, "worktree_mismatch");
}

/// Pages of one node each: a demoted page end is `1:<uuid>`, and both surfaces accept it back,
/// as they do the bare and `0:` forms.
#[tokio::test]
async fn query_graph_cursors_carry_the_rank_on_both_surfaces() {
    let mut w = World::new().await;
    set_active(&mut w.app, Some(&w.p.clone())).await;
    let task = |title: &str, status: &str| {
        json!({"type": "task", "title": title, "body": "", "status": status,
               "provenance": [{"kind": "url", "ref": "https://example.org/x"}]})
    };
    let r = rpc(
        &mut w.app,
        None,
        call(
            "submit_contribution",
            json!({"contribution": {"contributionId": "tasks-1", "nodes": [
                task("first done", "done"), task("second done", "done")
            ]}}),
        ),
    )
    .await;
    assert_eq!(data(&r)["status"], "applied", "{}", data(&r));

    let args = json!({"types": ["task"], "limit": 1});
    let first = data(&rpc(&mut w.app, None, call("query_graph", args)).await);
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    let id = first["nodes"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(cursor, format!("1:{id}"));

    let args = json!({"types": ["task"], "limit": 1, "cursor": cursor});
    let next = data(&rpc(&mut w.app, None, call("query_graph", args)).await);
    assert_eq!(next["nodes"][0]["title"], "second done");

    let base = format!(
        "/v1/graph/projects/{}/query?types=task&limit=1&cursor=",
        w.p
    );
    for c in [cursor.clone(), cursor.replace(':', "%3A")] {
        let r = w.app.get(&format!("{base}{c}")).await;
        assert_eq!(r.status, 200, "{}", r.json());
        assert_eq!(r.json()["nodes"][0]["title"], "second done");
    }
    for c in [id.clone(), format!("0:{id}")] {
        let r = w.app.get(&format!("{base}{c}")).await;
        assert_eq!(r.status, 200, "{}", r.json());
    }
    for bad in ["2:", "1:", "x:"] {
        let r = w.app.get(&format!("{base}{bad}not-a-uuid")).await;
        assert_eq!(r.status, 400, "{bad}");
    }
    let r = w.app.get(&format!("{base}2:{id}")).await;
    assert_eq!(r.status, 400, "unknown rank");
}
