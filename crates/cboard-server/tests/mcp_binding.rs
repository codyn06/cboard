//! `X-Cboard-Project` binds a local `/mcp` request to one project, whatever the window has open.

mod common;
use axum::{
    body::Body,
    http::{header, Request},
};
use common::{mcp::*, world::*, *};
use serde_json::{json, Value};

/// A JSON-RPC POST to `/mcp` carrying the given `X-Cboard-Project` values (none, one or several).
async fn bound(app: &mut TestApp, projects: &[&str], origin: Option<&str>, body: Value) -> Resp {
    let mut b = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json");
    for p in projects {
        b = b.header("x-cboard-project", *p);
    }
    if let Some(o) = origin {
        b = b.header(header::ORIGIN, o);
    }
    app.send(b.body(Body::from(body.to_string())).unwrap())
        .await
}

/// A JSON-RPC POST to `path` (for example `/mcp/p/<uuid>`).
async fn at_path(app: &mut TestApp, path: &str, projects: &[&str], body: Value) -> Resp {
    let mut b = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json");
    for p in projects {
        b = b.header("x-cboard-project", *p);
    }
    app.send(b.body(Body::from(body.to_string())).unwrap())
        .await
}

fn nodes_in(app: &TestApp, project: &str) -> i64 {
    app.db
        .writer()
        .query_row(
            "SELECT count(*) FROM graph_nodes WHERE project_id = ?1",
            [project],
            |r| r.get(0),
        )
        .unwrap()
}

fn claim(id: &str) -> Value {
    json!({"contribution": {
        "contributionId": id,
        "nodes": [{"ref": "c", "type": "claim", "title": format!("Claim {id}"), "body": "Body", "provenance": source()}],
        "edges": []
    }})
}

/// Two projects: P1 (bound by header) and P2, which the window has open.
async fn two_projects() -> (World, String, String) {
    let mut w = World::new().await;
    let p1 = w.p.clone();
    let p2 = w.app.project("Other project").await;
    set_active(&mut w.app, Some(&p2)).await;
    (w, p1, p2)
}

#[tokio::test]
async fn bound_whoami_and_writes_use_the_header_project_not_the_open_one() {
    let (mut w, p1, p2) = two_projects().await;
    let me = data(&bound(&mut w.app, &[&p1], None, call("whoami", json!({}))).await);
    assert_eq!(me["project"]["id"], p1.as_str());

    let (before1, before2) = (nodes_in(&w.app, &p1), nodes_in(&w.app, &p2));
    let sub = data(
        &bound(
            &mut w.app,
            &[&p1],
            None,
            call("submit_contribution", claim("bind-1")),
        )
        .await,
    );
    assert_eq!(sub["status"], "applied");
    assert_eq!(nodes_in(&w.app, &p1), before1 + 1);
    assert_eq!(nodes_in(&w.app, &p2), before2);

    // No header: the open project (P2), as before.
    let me = data(&rpc(&mut w.app, None, call("whoami", json!({}))).await);
    assert_eq!(me["project"]["id"], p2.as_str());
}

#[tokio::test]
async fn window_switch_between_whoami_and_submit_cannot_redirect_a_bound_write() {
    let (mut w, p1, p2) = two_projects().await;
    set_active(&mut w.app, Some(&p1)).await;
    let me = data(&bound(&mut w.app, &[&p1], None, call("whoami", json!({}))).await);
    assert_eq!(me["project"]["id"], p1.as_str());
    // The user switches projects in the window between the agent's check and its write.
    set_active(&mut w.app, Some(&p2)).await;
    let (before1, before2) = (nodes_in(&w.app, &p1), nodes_in(&w.app, &p2));
    let sub = data(
        &bound(
            &mut w.app,
            &[&p1],
            None,
            call("submit_contribution", claim("race-bound")),
        )
        .await,
    );
    assert_eq!(sub["status"], "applied");
    assert_eq!(nodes_in(&w.app, &p1), before1 + 1);
    assert_eq!(nodes_in(&w.app, &p2), before2);

    // Control: the same sequence unbound lands in P2, so this test detects the race.
    set_active(&mut w.app, Some(&p1)).await;
    let me = data(&rpc(&mut w.app, None, call("whoami", json!({}))).await);
    assert_eq!(me["project"]["id"], p1.as_str());
    set_active(&mut w.app, Some(&p2)).await;
    let (before1, before2) = (nodes_in(&w.app, &p1), nodes_in(&w.app, &p2));
    data(
        &rpc(
            &mut w.app,
            None,
            call("submit_contribution", claim("race-unbound")),
        )
        .await,
    );
    assert_eq!(nodes_in(&w.app, &p1), before1);
    assert_eq!(nodes_in(&w.app, &p2), before2 + 1);
}

#[tokio::test]
async fn batches_bind_every_message() {
    let (mut w, p1, p2) = two_projects().await;
    let (before1, before2) = (nodes_in(&w.app, &p1), nodes_in(&w.app, &p2));
    let mut a = call("submit_contribution", claim("batch-a"));
    let mut b = call("submit_contribution", claim("batch-b"));
    let mut who = call("whoami", json!({}));
    a["id"] = json!(1);
    b["id"] = json!(2);
    who["id"] = json!(3);
    let r = bound(&mut w.app, &[&p1], None, json!([a, b, who])).await;
    assert_eq!(r.status, 200);
    let replies = r.json();
    for reply in replies.as_array().unwrap() {
        assert!(reply["result"]["isError"].is_null(), "{reply}");
    }
    let text = replies[2]["result"]["content"][0]["text"].as_str().unwrap();
    let me: Value = serde_json::from_str(text).unwrap();
    assert_eq!(me["data"]["project"]["id"], p1.as_str());
    assert_eq!(nodes_in(&w.app, &p1), before1 + 2);
    assert_eq!(nodes_in(&w.app, &p2), before2);
}

#[tokio::test]
async fn bound_resources_read_uses_the_header_project() {
    let (mut w, p1, _p2) = two_projects().await;
    let ops =
        json!({"ops": [{"op": "create", "kind": "NotebookDoc", "meta": {"title": "Bound notes"}}]});
    data(&bound(&mut w.app, &[&p1], None, call("write_scene_ops", ops)).await);
    let read = json!({"jsonrpc": "2.0", "id": 1, "method": "resources/read", "params": {"uri": "cboard://project/scene/tree"}});
    let bound_tree = bound(&mut w.app, &[&p1], None, read.clone())
        .await
        .json()
        .to_string();
    assert!(bound_tree.contains("Bound notes"), "{bound_tree}");
    let open_tree = rpc(&mut w.app, None, read).await.json().to_string();
    assert!(!open_tree.contains("Bound notes"), "{open_tree}");
}

#[tokio::test]
async fn resources_read_with_a_bad_or_unknown_header_fails_without_falling_back() {
    let (mut w, _p1, _p2) = two_projects().await;
    // The open project (P2) has a doc a fallback would leak.
    let ops =
        json!({"ops": [{"op": "create", "kind": "NotebookDoc", "meta": {"title": "Open notes"}}]});
    data(&rpc(&mut w.app, None, call("write_scene_ops", ops)).await);
    let read = json!({"jsonrpc": "2.0", "id": 1, "method": "resources/read", "params": {"uri": "cboard://project/scene/tree"}});
    let open_tree = rpc(&mut w.app, None, read.clone()).await.json().to_string();
    assert!(open_tree.contains("Open notes"), "{open_tree}");
    for (header, want) in [
        ("019a4000-0000-7000-8000-0000000000ff", "PROJECT_NOT_FOUND"),
        ("not-a-uuid", "BAD_PROJECT"),
    ] {
        let reply = bound(&mut w.app, &[header], None, read.clone())
            .await
            .json();
        assert_eq!(reply["error"]["code"], -32602, "{header}: {reply}");
        assert!(
            reply["error"]["message"].as_str().unwrap().contains(want),
            "{header}: {reply}"
        );
        assert!(reply.get("result").is_none(), "{header}: {reply}");
        assert!(
            !reply.to_string().contains("Open notes"),
            "{header}: {reply}"
        );
    }
}

#[tokio::test]
async fn bad_or_unknown_headers_fail_cleanly_and_write_nothing() {
    let (mut w, p1, p2) = two_projects().await;
    let (before1, before2) = (nodes_in(&w.app, &p1), nodes_in(&w.app, &p2));
    let unknown = "019a4000-0000-7000-8000-0000000000ff";
    let cases: [(&[&str], &str); 4] = [
        (&[""], "BAD_PROJECT"),
        (&["not-a-uuid"], "BAD_PROJECT"),
        (&[p1.as_str(), p2.as_str()], "BAD_PROJECT"),
        (&[unknown], "PROJECT_NOT_FOUND"),
    ];
    for (headers, want) in cases {
        let r = bound(
            &mut w.app,
            headers,
            None,
            call("submit_contribution", claim("bad")),
        )
        .await;
        assert_eq!(code(&r), want, "{headers:?}");
        let r = bound(&mut w.app, headers, None, call("whoami", json!({}))).await;
        assert_eq!(code(&r), want, "{headers:?}");
    }
    // A value that is not visible ASCII (to_str fails) is refused too.
    let mut req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(call("whoami", json!({})).to_string()))
        .unwrap();
    req.headers_mut().insert(
        "x-cboard-project",
        axum::http::HeaderValue::from_bytes(b"\xe9t\xe9").unwrap(),
    );
    assert_eq!(code(&w.app.send(req).await), "BAD_PROJECT");
    assert_eq!(nodes_in(&w.app, &p1), before1);
    assert_eq!(nodes_in(&w.app, &p2), before2);
}

#[tokio::test]
async fn uppercase_header_binds_the_same_project() {
    let (mut w, p1, _p2) = two_projects().await;
    let upper = p1.to_ascii_uppercase();
    let me = data(&bound(&mut w.app, &[&upper], None, call("whoami", json!({}))).await);
    assert_eq!(me["project"]["id"], p1.as_str());
}

#[tokio::test]
async fn archived_project_still_binds() {
    let (mut w, _p1, p2) = two_projects().await;
    let p3 = w.app.project("To archive").await;
    let r = w
        .app
        .post(&format!("/v1/projects/{p3}/archive"), json!({}))
        .await;
    assert!(r.status < 300, "{}", String::from_utf8_lossy(&r.body));
    let me = data(&bound(&mut w.app, &[&p3], None, call("whoami", json!({}))).await);
    assert_eq!(me["project"]["id"], p3.as_str());
    // A write follows the archive rules that already apply to an open archived project.
    let before2 = nodes_in(&w.app, &p2);
    let r = bound(
        &mut w.app,
        &[&p3],
        None,
        call("submit_contribution", claim("archived")),
    )
    .await;
    let reply = r.json();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(nodes_in(&w.app, &p3), 0);
    assert_eq!(nodes_in(&w.app, &p2), before2);
}

#[tokio::test]
async fn protocol_methods_ignore_the_binding() {
    let mut w = World::new().await;
    set_active(&mut w.app, None).await;
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}});
    let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    for headers in [
        &["not-a-uuid"][..],
        &["019a4000-0000-7000-8000-0000000000ff"][..],
        &[][..],
    ] {
        let r = bound(&mut w.app, headers, None, init.clone()).await;
        assert_eq!(r.status, 200);
        assert!(r.json()["result"]["protocolVersion"].is_string());
        let r = bound(&mut w.app, headers, None, list.clone()).await;
        assert_eq!(r.json()["result"]["tools"].as_array().unwrap().len(), 27);
        let r = bound(&mut w.app, headers, None, call("graph_guide", json!({}))).await;
        assert!(r.json()["result"]["isError"].is_null());
    }
}

#[tokio::test]
async fn cross_origin_requests_are_refused_before_the_binding() {
    let (mut w, p1, _p2) = two_projects().await;
    let r = bound(
        &mut w.app,
        &[&p1],
        Some("http://evil.example"),
        call("whoami", json!({})),
    )
    .await;
    assert_eq!(r.status, 403);
}

#[tokio::test]
async fn a_project_path_binds_like_the_header_and_validates_the_project() {
    let (mut w, p1, p2) = two_projects().await;
    // /mcp/p/<uuid> (any case) runs against that project, not the open one.
    let path = format!("/mcp/p/{}", p1.to_ascii_uppercase());
    let me = data(&at_path(&mut w.app, &path, &[], call("whoami", json!({}))).await);
    assert_eq!(me["project"]["id"], p1.as_str());
    // The header may repeat the path's project, not name another one.
    let same = at_path(&mut w.app, &path, &[&p1], call("whoami", json!({}))).await;
    assert_eq!(data(&same)["project"]["id"], p1.as_str());
    let clash = at_path(&mut w.app, &path, &[&p2], call("whoami", json!({}))).await;
    assert_eq!(clash.json()["result"]["isError"], true);
    // A well-formed id of an unknown project is a tool error, a malformed one is not a route.
    let unknown = "/mcp/p/019a4000-0000-7000-8000-0000000000ff";
    let r = at_path(&mut w.app, unknown, &[], call("whoami", json!({}))).await;
    assert_eq!(r.json()["result"]["isError"], true);
    assert!(
        r.json().to_string().contains("PROJECT_NOT_FOUND"),
        "{}",
        r.json()
    );
    let r = at_path(&mut w.app, "/mcp/p/nope", &[], call("whoami", json!({}))).await;
    assert_eq!(r.status, 404);
    // The host guard still applies to the project path.
    let evil = bound_path_origin(&mut w.app, &path, "http://evil.example").await;
    assert!(evil.status == 403 || evil.status == 400, "{}", evil.status);
}

async fn bound_path_origin(app: &mut TestApp, path: &str, origin: &str) -> Resp {
    let b = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, origin)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json");
    app.send(
        b.body(Body::from(call("whoami", json!({})).to_string()))
            .unwrap(),
    )
    .await
}
