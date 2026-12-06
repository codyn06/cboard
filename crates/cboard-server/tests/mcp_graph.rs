//! `/mcp` and `/mcp/p/<id>` with the graph tools (ticket 4a). The golden MCP fixtures are replayed
//! against the real router: first the protocol cases, then every graph tool over the scenario of the
//! REST tests (`common::world`). A tool result carries its payload as JSON text; both sides are
//! parsed before the shape comparison. The board and journal tools are in mcp_board.rs and
//! mcp_journal.rs.

mod common;
use axum::{
    body::{Body, Bytes},
    http::{header, Request},
};
use common::{mcp::*, world::*, *};
use serde_json::{json, Value};
use std::time::Duration;

/// The tools of `tools/list`, in the captured order: identity, boards, journal, then the graph.
const TOOLS: [&str; 23] = [
    "list_projects",
    "whoami",
    "list_boards",
    "read_human_board",
    "read_ai_board",
    "render_board_snapshot",
    "create_ai_board",
    "apply_ai_board_ops",
    "list_journal_entries",
    "add_journal_entry",
    "update_journal_entry",
    "get_project",
    "query_graph",
    "get_graph_node",
    "query_graph_edges",
    "graph_paths",
    "graph_changed_since",
    "graph_activity",
    "submit_contribution",
    "get_contribution_status",
    "graph_guide",
    "graph_health",
    "render_view",
];

/// `tools/list`: all 23 tools, each equal to the captured one (description, schema, annotations),
/// in the captured order.
fn check_tool_list(name: &str, resp: &Resp) {
    let captured = unplaceholder(&fixture(name)["response"]["body"]["result"]["tools"]);
    let served = resp.json()["result"]["tools"].clone();
    let names: Vec<&str> = served
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 23, "{name}");
    assert_eq!(names, TOOLS, "{name}");
    assert_eq!(served, captured, "{name}");
}

#[tokio::test]
async fn mcp_graph_protocol_fixtures() {
    let mut w = World::new().await;
    let rw = w.rw.clone();
    for name in [
        "initialize",
        "initialize-old-version",
        "initialize-project-url",
        "ping",
        "notification-initialized",
        "batch-authenticated",
        "prompts-list",
        "prompts-get-orient",
        "prompts-get-record",
        "prompts-get-invalid",
        "prompts-get-unknown",
        "tools-call-unknown-tool",
        "tools-call-bad-arguments",
        "unknown-method",
        "resources-list",
        "not-a-jsonrpc-message",
        "invalid-json-authenticated",
        "missing-accept-header",
        "get-method",
        "put-method",
        "delete-method",
        "bad-origin",
        "project-url-token-other-project",
    ] {
        replay_exact(
            &mut w.app,
            &format!("mcp/protocol/{name}"),
            Auth::Token(&rw),
        )
        .await;
    }
    // Anonymous callers: the same list, public reads, no batches, size and syntax errors.
    for name in [
        "initialize-anonymous",
        "project-url-anonymous",
        "batch-anonymous",
        "invalid-json-anonymous",
        "anonymous-body-too-large",
        "bad-host",
    ] {
        replay_exact(&mut w.app, &format!("mcp/protocol/{name}"), Auth::None).await;
    }
    // Credentials that are no token.
    let bogus = format!("cbp_{}", "x".repeat(43));
    replay_exact(&mut w.app, "mcp/protocol/bad-token", Auth::Token(&bogus)).await;
    replay_exact(
        &mut w.app,
        "mcp/protocol/malformed-authorization",
        Auth::Raw("Bearer nope"),
    )
    .await;
    // tools/list is the captured list: 23 tools.
    let r = replay_tools_list(&mut w, "mcp/protocol/tools-list", Auth::Token(&rw)).await;
    check_tool_list("mcp/protocol/tools-list", &r);
    let r = replay_tools_list(&mut w, "mcp/protocol/tools-list-anonymous", Auth::None).await;
    check_tool_list("mcp/protocol/tools-list-anonymous", &r);
}

/// Sends a fixture and requires only its status (the body is compared by the caller).
async fn replay_tools_list(w: &mut World, name: &str, auth: Auth<'_>) -> Resp {
    let req = build(&mut w.app, name, &auth, |_| {});
    let r = w.app.send(req).await;
    assert_eq!(r.status, 200);
    r
}

#[tokio::test]
async fn mcp_graph_method_and_token_order() {
    let mut w = World::new().await;
    // A bad token is refused before the method is looked at; any other method is 405.
    let bogus = format!("cbp_{}", "x".repeat(43));
    let get = |tok: Option<&str>| {
        let mut b = Request::builder()
            .method("GET")
            .uri("/mcp")
            .header(header::HOST, HOST);
        if let Some(t) = tok {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        b.body(Body::empty()).unwrap()
    };
    let r = w.app.send(get(Some(&bogus))).await;
    assert_eq!(r.status, 401);
    assert_eq!(
        r.header("www-authenticate"),
        Some("Bearer realm=\"cboard\"")
    );
    let r = w.app.send(get(None)).await;
    assert_eq!(
        (r.status, r.json()),
        (405, json!({"code": "METHOD_NOT_ALLOWED"}))
    );
    // Other paths are not MCP.
    for path in ["/mcp/", "/mcp/p/nope", "/mcpx"] {
        let r = w.app.get(path).await;
        assert_eq!(r.status, 404, "{path}");
    }
    // Wrong content type and a missing Accept are the SDK's errors (415, 406).
    let rw = w.rw.clone();
    let send = |ct: Option<&str>, accept: &str| {
        let mut b = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, HOST)
            .header(header::AUTHORIZATION, format!("Bearer {rw}"))
            .header(header::ACCEPT, accept.to_owned());
        if let Some(ct) = ct {
            b = b.header(header::CONTENT_TYPE, ct.to_owned());
        }
        b.body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
            .unwrap()
    };
    let r = w
        .app
        .send(send(
            Some("text/plain"),
            "application/json, text/event-stream",
        ))
        .await;
    assert_eq!(r.status, 415);
    assert_eq!(r.json()["error"]["code"], -32000);
    let r = w
        .app
        .send(send(None, "application/json, text/event-stream"))
        .await;
    assert_eq!(r.status, 415);
    let r = w
        .app
        .send(send(Some("application/json"), "text/event-stream"))
        .await;
    assert_eq!(r.status, 406);
    // An unsupported protocol version header is refused for everything but initialize.
    let versioned = |version: &str, body: &str| {
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, HOST)
            .header(header::AUTHORIZATION, format!("Bearer {rw}"))
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::CONTENT_TYPE, "application/json")
            .header("mcp-protocol-version", version.to_owned())
            .body(Body::from(body.to_owned()))
            .unwrap()
    };
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let r = w.app.send(versioned("1999-01-01", ping)).await;
    assert_eq!(r.status, 400);
    assert!(r.json()["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("Bad Request: Unsupported protocol version: 1999-01-01"));
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#;
    let r = w.app.send(versioned("1999-01-01", init)).await;
    assert_eq!(r.status, 200);
    assert_eq!(
        r.json()["result"]["protocolVersion"],
        "2025-11-25",
        "an unknown version gets the latest"
    );
    // Two initialize requests in one batch.
    let r = w
        .app
        .send(versioned("2025-06-18", &format!("[{init},{init}]")))
        .await;
    assert_eq!(r.status, 400);
}

#[tokio::test]
async fn mcp_graph_anonymous_body_deadline() {
    let mut app = TestApp::with_config(|c| c.mcp_body_timeout = Duration::from_millis(200));
    // A body that starts and never ends: 408 at the deadline.
    let stalled =
        futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"{\"jsonrpc\""))])
            .chain(futures_util::stream::pending());
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from_stream(stalled))
        .unwrap();
    let r = tokio::time::timeout(Duration::from_secs(5), app.send(req))
        .await
        .unwrap();
    assert_eq!(r.status, 408);
    assert_eq!(
        r.error(),
        (
            "REQUEST_TIMEOUT".to_owned(),
            "Request body took too long.".to_owned()
        )
    );
    // An authenticated caller is not subject to it (its body is read by the transport).
}

use futures_util::StreamExt;

/// Applies a fixture-captured contribution sent as base64 to this world: the captured node id the
/// edge points at is replaced by the real one.
fn rebind_b64(captured_target: &str, real: &str) -> impl FnOnce(&mut Value) {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let (captured_target, real) = (captured_target.to_owned(), real.to_owned());
    move |body: &mut Value| {
        let args = &mut body["params"]["arguments"];
        let text = String::from_utf8(
            STANDARD
                .decode(args["contribution_b64"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        let text = text.replace(&captured_target, &real);
        args["contribution_b64"] = STANDARD.encode(text).into();
    }
}

#[tokio::test]
async fn mcp_graph_tool_fixtures() {
    let mut w = World::loaded().await;
    w.public_claims().await;
    let (rw, ro, pubtok) = (w.rw.clone(), w.ro.clone(), w.pubtok.clone());
    // Projects the capture had besides the main and the public one.
    let private = create(&mut w.app, json!({"title": "cboard"})).await;
    w.app.bind("private-project", &private);
    let seed = issue(&mut w.app, &private, &ALL_SCOPES, 30).await;
    let throwaway = create(&mut w.app, json!({"title": "throwaway"})).await;
    w.app.bind("throwaway-project", &throwaway);
    let thrown = issue(&mut w.app, &throwaway, &ALL_SCOPES, 30).await;
    let r = w
        .app
        .post(&format!("/v1/projects/{throwaway}/archive"), json!({}))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));

    let f = |n: &str| format!("mcp/tools/{n}");
    let app = &mut w.app;
    // Identity and projects.
    for n in [
        "list_projects",
        "whoami",
        "get_project",
        "get_project-other-project",
        "get_project-bad-uuid",
    ] {
        replay(app, &f(n), Auth::Token(&rw)).await;
    }
    replay(app, &f("whoami-read-only"), Auth::Token(&ro)).await;
    replay(app, &f("seed-token-whoami"), Auth::Token(&seed)).await;
    for n in [
        "whoami-anonymous",
        "list_projects-anonymous",
        "get_project-anonymous-private",
        "get_project-anonymous-public",
        "graph_guide-anonymous",
    ] {
        replay(app, &f(n), Auth::None).await;
    }
    // Reads.
    for n in [
        "query_graph",
        "query_graph-types",
        "query_graph-traverse",
        "query_graph-invalid",
        "get_graph_node",
        "get_graph_node-missing",
        "query_graph_edges",
        "graph_paths",
        "graph_paths-invalid-depth",
        "graph_paths-no-path",
        "graph_changed_since",
        "graph_changed_since-cursor",
        "graph_activity",
        "graph_health",
        "render_view",
        "render_view-invalid-slug",
        "render_view-raw-listing",
        "graph_guide",
        "forbidden-other-project",
    ] {
        replay(app, &f(n), Auth::Token(&rw)).await;
    }
    for n in [
        "query_graph-anonymous-private",
        "query_graph-anonymous-public",
    ] {
        replay(app, &f(n), Auth::None).await;
    }
    replay(app, &f("public-token-query-own"), Auth::Token(&pubtok)).await;
    // Writes, in capture order (the status read needs the first contribution).
    replay(app, &f("submit_contribution"), Auth::Token(&rw)).await;
    let target = app.ids["uuid#18"].clone();
    // The captured base64 names node uuid#18 of the capture by its real id.
    let captured = {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let b64 = fixture(&f("submit_contribution-b64"))["request"]["body"]["params"]["arguments"]
            ["contribution_b64"]
            .as_str()
            .unwrap()
            .to_owned();
        let text = String::from_utf8(STANDARD.decode(b64).unwrap()).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        v["edges"][0]["to"].as_str().unwrap().to_owned()
    };
    replay_with(
        app,
        &f("submit_contribution-b64"),
        Auth::Token(&rw),
        rebind_b64(&captured, &target),
    )
    .await;
    for n in [
        "submit_contribution-conflict",
        "submit_contribution-neither",
        "get_contribution_status",
        "get_contribution_status-missing",
    ] {
        replay(app, &f(n), Auth::Token(&rw)).await;
    }
    replay(app, &f("submit_contribution-read-only"), Auth::Token(&ro)).await;
    replay(app, &f("submit_contribution-anonymous"), Auth::None).await;
    // An archived project reads but refuses writes (CB451 as a tool error).
    replay(app, &f("archived-query_graph"), Auth::Token(&thrown)).await;
    replay(
        app,
        &f("archived-submit_contribution"),
        Auth::Token(&thrown),
    )
    .await;
}

#[tokio::test]
async fn mcp_graph_query_results_are_fitted_and_continue() {
    let mut w = World::new().await;
    let (rw, p) = (w.rw.clone(), w.p.clone());
    // 60 claims of ~1.2 KB each (> 24 KB together), contributed through the tool.
    let nodes: Vec<Value> = (0..60)
        .map(|i| {
            json!({"type": "claim", "title": format!("Budget claim number {i:03} about topic{i}"),
                   "body": format!("{} {i}", "lorem ".repeat(200)), "provenance": source()})
        })
        .collect();
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call(
            "submit_contribution",
            json!({
                "project_id": p,
                "contribution": {"contributionId": "budget-1", "nodes": nodes},
            }),
        ),
    )
    .await;
    assert_eq!(
        data(&r)["status"],
        "applied",
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    // No text: listing, bodies untouched. The first page is cut to fit and continues.
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..40 {
        let mut args = json!({"project_id": p, "types": ["claim"], "limit": 300});
        if let Some(c) = &cursor {
            args["cursor"] = c.clone().into();
        }
        let r = rpc(&mut w.app, Some(&rw), call("query_graph", args)).await;
        let text = r.json()["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .len();
        assert!(text <= 24_000 + 700, "page of {text} bytes");
        let d = data(&r);
        let page: Vec<String> = d["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap().to_owned())
            .collect();
        assert!(!page.is_empty());
        seen.extend(page);
        match d["nextCursor"].as_str() {
            Some(c) => {
                assert_eq!(d["truncated"], true);
                assert!(d["notice"].as_str().unwrap().contains("trimmed"));
                cursor = Some(c.to_owned());
            }
            None => break,
        }
    }
    let unique: std::collections::HashSet<_> = seen.iter().collect();
    assert_eq!(
        (seen.len(), unique.len()),
        (60, 60),
        "every claim once, no loop"
    );
    // Text search trims bodies and says so.
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call(
            "query_graph",
            json!({"project_id": p, "text": "lorem budget claim", "limit": 3}),
        ),
    )
    .await;
    let d = data(&r);
    let first = &d["nodes"][0];
    assert_eq!(first["bodyTruncated"], true);
    assert_eq!(first["body"].as_str().unwrap().len(), 300);
    // A bad argument is a tool error, not a JSON-RPC error.
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call("query_graph", json!({"project_id": p, "limit": 0})),
    )
    .await;
    let j = r.json();
    assert_eq!(j["result"]["isError"], true);
    assert_eq!(
        j["result"]["content"][0]["text"],
        "Input validation error: Invalid arguments for tool query_graph: limit: Too small: expected number to be >=1"
    );
}

#[tokio::test]
async fn mcp_graph_tools_obey_scopes_and_projects() {
    let mut w = World::loaded().await;
    let (rw, ro, p) = (w.rw.clone(), w.ro.clone(), w.p.clone());
    // A read-only token reads (graph.read) but cannot write: forbidden, not not_found.
    let r = rpc(
        &mut w.app,
        Some(&ro),
        call(
            "get_contribution_status",
            json!({"project_id": p, "contribution_id": "x"}),
        ),
    )
    .await;
    assert_eq!(
        r.json()["result"]["content"][0]["text"],
        json!({"code": "forbidden", "message": "forbidden"}).to_string()
    );
    // The URL's project: a token of that project works, and the project id of a call may differ.
    let url = format!("/mcp/p/{p}");
    let req = Request::builder()
        .method("POST")
        .uri(&url)
        .header(header::HOST, HOST)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {rw}"))
        .body(Body::from(call("whoami", json!({})).to_string()))
        .unwrap();
    let r = w.app.send(req).await;
    assert_eq!(data(&r)["project"]["id"], p.as_str());
    // An archived project's guard is the database's: the tool error is PROJECT_ARCHIVED.
    w.app
        .post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call(
            "submit_contribution",
            json!({"project_id": p, "contribution": {"contributionId": "late", "nodes": []}}),
        ),
    )
    .await;
    assert_eq!(
        r.json()["result"]["content"][0]["text"],
        json!({"code": "PROJECT_ARCHIVED", "message": "PROJECT_ARCHIVED"}).to_string()
    );
    // graph_guide needs no project and no token.
    let r = rpc(&mut w.app, None, call("graph_guide", json!({}))).await;
    assert!(data(&r)["markdown"]
        .as_str()
        .unwrap()
        .starts_with("# cboard graph authoring guide"));
}
