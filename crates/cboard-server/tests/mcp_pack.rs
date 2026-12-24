//! `graph_pack` and `impacted_tests` over MCP.

mod common;

use common::{mcp::*, world::*, Resp};
use serde_json::{json, Value};

#[tokio::test]
async fn graph_pack_answers_with_the_pack_shape() {
    let mut w = World::new().await;
    set_active(&mut w.app, Some(&w.p.clone())).await;
    let r = rpc(
        &mut w.app,
        None,
        call("graph_pack", json!({"target": "anything"})),
    )
    .await;
    assert_eq!(data(&r)["truncated"], false);
}

async fn world() -> World {
    let mut w = World::new().await;
    set_active(&mut w.app, Some(&w.p.clone())).await;
    w
}

async fn tool(w: &mut World, name: &str, args: Value) -> Resp {
    rpc(&mut w.app, None, call(name, args)).await
}

#[tokio::test]
async fn graph_pack_validates_target_and_token_budget() {
    let mut w = world().await;
    for args in [
        json!({}),
        json!({"target": ""}),
        json!({"target": "x", "token_budget": 199}),
        json!({"target": "x", "token_budget": 20001}),
    ] {
        let r = tool(&mut w, "graph_pack", args.clone()).await;
        let message = fail(&r).to_string();
        assert!(
            message.contains("Input validation error"),
            "{args}: {message}"
        );
    }
    for budget in [200, 20000] {
        let args = json!({"target": "x", "token_budget": budget});
        let r = tool(&mut w, "graph_pack", args).await;
        assert_eq!(data(&r)["target"], "x");
    }
}

#[tokio::test]
async fn impacted_tests_needs_paths_or_symbols() {
    let mut w = world().await;
    for args in [
        json!({}),
        json!({"paths": []}),
        json!({"symbols": []}),
        json!({"paths": [], "symbols": []}),
    ] {
        let r = tool(&mut w, "impacted_tests", args).await;
        assert_eq!(code(&r), "INVALID_REQUEST");
    }
    for args in [json!({"paths": ["a.rs"]}), json!({"symbols": ["a.rs#f"]})] {
        let r = tool(&mut w, "impacted_tests", args).await;
        assert!(data(&r)["tests"].is_array());
    }
}

#[tokio::test]
async fn pack_tools_need_a_project() {
    let mut w = World::new().await;
    set_active(&mut w.app, None).await;
    for (name, args) in [
        ("graph_pack", json!({"target": "x"})),
        ("impacted_tests", json!({"paths": ["a.rs"]})),
    ] {
        let r = tool(&mut w, name, args).await;
        assert_eq!(code(&r), "NO_ACTIVE_PROJECT");
    }
}

#[tokio::test]
async fn pack_tools_report_sync_status_for_head_commit() {
    // With no workspace root, a commit differing from the synced one is stale.
    let synced = "a".repeat(40);
    let other = "1".repeat(40);
    let mut w = world().await;
    let calls = [
        ("graph_pack", json!({"target": "x"})),
        ("impacted_tests", json!({"paths": ["a.rs"]})),
    ];
    let with = |args: &Value, head: &str| {
        let mut args = args.clone();
        args["head_commit"] = head.into();
        args
    };
    // No repository node yet: nothing to compare with.
    for (name, args) in &calls {
        let r = tool(&mut w, name, with(args, &synced)).await;
        assert_eq!(data(&r)["sync_status"], Value::Null, "{name}");
    }
    let r = tool(
        &mut w,
        "submit_contribution",
        json!({"contribution": {"contributionId": "repo-1", "nodes": [{
            "type": "repository", "title": "repo", "body": "",
            "provenance": [{"kind": "repo", "repo": "https://example.org/r", "commit": synced, "path": "a.rs", "startLine": 1, "endLine": 1}]
        }]}}),
    )
    .await;
    assert_eq!(data(&r)["status"], "applied", "{}", data(&r));

    for (name, args) in &calls {
        let r = tool(&mut w, name, with(args, &synced.to_ascii_uppercase())).await;
        assert_eq!(data(&r)["sync_status"], "fresh", "{name}");
        let r = tool(&mut w, name, with(args, &other)).await;
        assert_eq!(data(&r)["sync_status"], "stale", "{name}");
        for args in [args.clone(), with(args, "--upload-pack=x")] {
            let r = tool(&mut w, name, args).await;
            assert_eq!(data(&r)["sync_status"], Value::Null, "{name}");
        }
    }
}
