//! sync_snapshot: reconcile, atomic state file, stdout summary line.
mod api_support;

use std::path::Path;

use api_support::*;
use cboard_context::api::{sync_snapshot, SyncInfo};
use cboard_context::model::Snapshot;
use serde_json::{json, Value};

#[tokio::test]
async fn it_writes_the_state_file_and_prints_the_summary_line() {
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
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("nested").join("state.json");
    let snapshot = Snapshot {
        nodes: vec![node("a"), node("b")],
        edges: vec![],
    };
    let summary = json!({"dirty": true, "files": {"ts": 2, "py": 0}, "symbols": 2, "edges": 0, "skipped": {}, "parseErrors": ["x.ts"]});
    let info = SyncInfo {
        project: PROJECT,
        repo: "fixture",
        commit: &"a".repeat(40),
        namespace: "fixture",
        summary: &summary,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let done = sync_snapshot(
        &api(&mock),
        &snapshot,
        &info,
        Some(&state),
        Path::new("."),
        &mut out,
        &mut err,
    )
    .await
    .unwrap();
    assert_eq!(done.contributions, 1);
    let line: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        line,
        json!({"commit": "a".repeat(40), "nodes": 2, "edges": 0, "contributions": 1, "summary": summary})
    );
    assert!(out.ends_with(b"\n") && out.iter().filter(|b| **b == b'\n').count() == 1);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(
        written,
        json!({"project": PROJECT, "repo": "fixture", "commit": "a".repeat(40), "digest": done.digest})
    );
    assert_eq!(done.digest.len(), 64);
    let leftovers: Vec<_> = std::fs::read_dir(state.parent().unwrap())
        .unwrap()
        .collect();
    assert_eq!(leftovers.len(), 1, "no temporary file is left behind");
    let err = String::from_utf8(err).unwrap();
    assert_eq!(
        err,
        "uncommitted changes were not synced (HEAD was read)\nfiles by language: ts 2; symbols 2; edges 0; skipped: none; parse errors: x.ts\n"
    );
}

#[tokio::test]
async fn a_failed_reconcile_writes_no_state() {
    let mock = serve(|_| Resp::status(403)).await;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let snapshot = Snapshot::default();
    let summary = json!({});
    let info = SyncInfo {
        project: PROJECT,
        repo: "r",
        commit: "c",
        namespace: "fixture",
        summary: &summary,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let error = sync_snapshot(
        &api(&mock),
        &snapshot,
        &info,
        Some(&state),
        Path::new("."),
        &mut out,
        &mut err,
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "Graph HTTP 403");
    assert!(!state.exists() && out.is_empty());
}
