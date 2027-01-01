//! Zero-token, active-project-scoped `/mcp` protocol and graph tool tests.

mod common;
use axum::{
    body::{Body, Bytes},
    http::{header, Request},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use common::{mcp::*, world::*, *};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};

const NO_ACTIVE_PROJECT_MSG: &str =
    "No project is currently open in cboard. Open a project in the cboard window first.";

/// The 20 tools of `tools/list` (no `list_projects`): 13 graph tools, 5 scene tools, 2 pack tools.
const TOOLS: [&str; 20] = [
    "whoami",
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
    "query_scene",
    "read_scene_node",
    "write_scene_ops",
    "get_design_tokens",
    "inspect_ui_frame",
    "graph_pack",
    "impacted_tests",
];

fn post_mcp(
    host: &str,
    origin: Option<&str>,
    accept: &str,
    content_type: Option<&str>,
    body: &str,
) -> Request<Body> {
    let mut b = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, host)
        .header(header::ACCEPT, accept);
    if let Some(o) = origin {
        b = b.header(header::ORIGIN, o);
    }
    if let Some(ct) = content_type {
        b = b.header(header::CONTENT_TYPE, ct);
    }
    b.body(Body::from(body.to_owned())).unwrap()
}

#[tokio::test]
async fn mcp_graph_protocol_and_security() {
    let mut w = World::new().await;

    // Initialize works with zero Authorization header.
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}});
    let r = rpc(&mut w.app, None, init.clone()).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["result"]["protocolVersion"], "2025-11-25");

    // Ping, notifications/initialized, resources/list, and batches work without tokens.
    let r = rpc(
        &mut w.app,
        None,
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
    )
    .await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["result"], json!({}));

    let r = rpc(
        &mut w.app,
        None,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(r.status, 202);
    assert!(r.body.is_empty());

    let r = rpc(
        &mut w.app,
        None,
        json!([
            {"jsonrpc": "2.0", "id": 1, "method": "ping"},
            {"jsonrpc": "2.0", "id": 2, "method": "resources/list"}
        ]),
    )
    .await;
    assert_eq!(r.status, 200);
    let batch = r.json();
    assert_eq!(batch.as_array().unwrap().len(), 2);
    // resources/list names the scene resources (M2).
    assert_eq!(
        batch[1]["result"]["resources"][0]["uri"],
        "cboard://project/scene/tree"
    );

    // tools/list returns 20 tools, excludes list_projects, and has no project_id parameters.
    let r = rpc(
        &mut w.app,
        None,
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
    )
    .await;
    assert_eq!(r.status, 200);
    let tools = r.json()["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 20);
    assert_eq!(names, TOOLS);
    assert!(!names.contains(&"list_projects"));
    for t in &tools {
        let props = t["inputSchema"]["properties"].as_object();
        assert!(
            props.is_none_or(|p| !p.contains_key("project_id")),
            "{} must not have project_id property",
            t["name"]
        );
        let req = t["inputSchema"]["required"].as_array();
        assert!(
            req.is_none_or(|r| !r.iter().any(|v| v == "project_id")),
            "{} must not require project_id",
            t["name"]
        );
    }

    // prompts/list and prompts/get work without project_id.
    let r = rpc(
        &mut w.app,
        None,
        json!({"jsonrpc": "2.0", "id": 4, "method": "prompts/list"}),
    )
    .await;
    assert_eq!(r.status, 200);
    let prompts = r.json()["result"]["prompts"].as_array().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    for p in &prompts {
        let args = p["arguments"].as_array().unwrap();
        assert!(
            !args.iter().any(|a| a["name"] == "project_id"),
            "prompt {} must not have project_id",
            p["name"]
        );
    }
    let r = rpc(
        &mut w.app,
        None,
        json!({"jsonrpc": "2.0", "id": 5, "method": "prompts/get", "params": {"name": "orient", "arguments": {"topic": "graph"}}}),
    )
    .await;
    assert_eq!(r.status, 200);
    assert!(r.json()["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("topic \"graph\""));

    let r = rpc(
        &mut w.app,
        None,
        json!({"jsonrpc": "2.0", "id": 6, "method": "prompts/get", "params": {"name": "record", "arguments": {"kind": "decision"}}}),
    )
    .await;
    assert_eq!(r.status, 200);
    assert!(r.json()["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("decision"));

    // Unknown subpaths and malformed project ids return 404.
    for path in ["/mcp/", "/mcp/p/nope", "/mcpx"] {
        let r = w.app.get(path).await;
        assert_eq!(r.status, 404, "{path}");
        let r = w
            .app
            .send(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header(header::HOST, HOST)
                    .header(header::ACCEPT, "application/json, text/event-stream")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(init.to_string()))
                    .unwrap(),
            )
            .await;
        assert_eq!(r.status, 404, "POST {path}");
    }

    // `/mcp/p/<uuid>` is an MCP endpoint (bound to that project): POST answers, GET is not allowed.
    let p_url = format!("/mcp/p/{}", w.p);
    assert_eq!(w.app.get(&p_url).await.status, 405, "GET {p_url}");
    let r = w
        .app
        .send(
            Request::builder()
                .method("POST")
                .uri(&p_url)
                .header(header::HOST, HOST)
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(init.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, 200, "POST {p_url}");

    // DNS rebinding guard: non-loopback Host and non-loopback Origin are rejected with 403.
    let r = w
        .app
        .send(post_mcp(
            "evil.example:5393",
            None,
            "application/json, text/event-stream",
            Some("application/json"),
            &init.to_string(),
        ))
        .await;
    assert_eq!(r.status, 403);

    let r = w
        .app
        .send(post_mcp(
            HOST,
            Some("https://evil.example"),
            "application/json, text/event-stream",
            Some("application/json"),
            &init.to_string(),
        ))
        .await;
    assert_eq!(r.status, 403);

    // GET /mcp returns 405; bad Content-Type -> 415; missing Accept -> 406.
    let r = w
        .app
        .send(
            Request::builder()
                .method("GET")
                .uri("/mcp")
                .header(header::HOST, HOST)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(
        (r.status, r.json()),
        (405, json!({"code": "METHOD_NOT_ALLOWED"}))
    );

    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let r = w
        .app
        .send(post_mcp(
            HOST,
            None,
            "application/json, text/event-stream",
            Some("text/plain"),
            ping,
        ))
        .await;
    assert_eq!(r.status, 415);

    let r = w
        .app
        .send(post_mcp(
            HOST,
            None,
            "text/event-stream",
            Some("application/json"),
            ping,
        ))
        .await;
    assert_eq!(r.status, 406);

    // Unsupported mcp-protocol-version is rejected for non-initialize calls.
    let r = w
        .app
        .send(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::HOST, HOST)
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("mcp-protocol-version", "1999-01-01")
                .body(Body::from(ping))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, 400);
}

#[tokio::test]
async fn mcp_graph_body_deadline() {
    let mut app = TestApp::with_config(|c| c.mcp_body_timeout = Duration::from_millis(200));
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
    let r = tokio::time::timeout(Duration::from_secs(30), app.send(req))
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
}

#[tokio::test]
async fn mcp_graph_active_project_scoping_and_lifecycle() {
    let mut w = World::new().await;
    let p1 = w.p.clone();
    let p2 = create(&mut w.app, json!({"title": "Second active project"})).await;

    // 1. With no active project set, project-scoped tools & whoami fail cleanly; graph_guide works.
    for (tool, args) in [
        ("whoami", json!({})),
        ("get_project", json!({})),
        ("query_graph", json!({})),
        ("graph_health", json!({})),
        ("graph_activity", json!({})),
        ("render_view", json!({"view": "prd"})),
        (
            "submit_contribution",
            json!({"contribution": {"contributionId": "early", "nodes": []}}),
        ),
    ] {
        let r = rpc(&mut w.app, None, call(tool, args)).await;
        assert_eq!(code(&r), "NO_ACTIVE_PROJECT", "{tool}");
        assert_eq!(
            fail(&r)["message"],
            Value::String(NO_ACTIVE_PROJECT_MSG.to_owned()),
            "{tool}"
        );
    }

    let guide = rpc(&mut w.app, None, call("graph_guide", json!({}))).await;
    assert!(data(&guide)["markdown"]
        .as_str()
        .unwrap()
        .starts_with("# cboard graph authoring guide"));

    // 2. Pin p1: whoami and all graph tools operate on p1 without project_id.
    set_active(&mut w.app, Some(&p1)).await;
    let who = data(&rpc(&mut w.app, None, call("whoami", json!({}))).await);
    assert_eq!(who["project"]["id"], p1.as_str());
    assert_eq!(who["project"]["title"], "Golden capture project");
    assert_eq!(who["user"]["id"], w.app.user.as_str());
    assert_eq!(who["user"]["display_name"], "You");
    assert_eq!(who["role"], "owner");
    assert_eq!(who["readOnly"], false);

    let gp = data(&rpc(&mut w.app, None, call("get_project", json!({}))).await);
    assert_eq!(gp["project"]["id"], p1.as_str());
    assert!(gp["registry"].is_object());

    // Submit contributions via plain JSON and base64.
    let contrib = json!({
        "contributionId": "mcp-c1",
        "nodes": [
            {"ref": "q", "type": "question", "title": "How should local MCP auth work?", "body": "Question body", "provenance": source()},
            {"ref": "c", "type": "claim", "title": "Local MCP uses zero tokens", "body": "Claim body", "provenance": source()}
        ],
        "edges": [
            {"type": "answers", "from": "c", "to": "q", "provenance": source()}
        ]
    });
    let sub1 = data(
        &rpc(
            &mut w.app,
            None,
            call("submit_contribution", json!({"contribution": contrib})),
        )
        .await,
    );
    assert_eq!(sub1["status"], "applied");
    let q_id = sub1["nodeIds"][0].as_str().unwrap().to_owned();
    let c_id = sub1["nodeIds"][1].as_str().unwrap().to_owned();

    let contrib_b64 = STANDARD.encode(
        json!({
            "contributionId": "mcp-c2",
            "nodes": [
                {"ref": "e", "type": "claim", "title": "Loopback guard passes", "body": "Verified", "provenance": source()}
            ],
            "edges": [
                {"type": "supports", "from": "e", "to": c_id, "provenance": source()}
            ]
        })
        .to_string(),
    );
    let sub2 = data(
        &rpc(
            &mut w.app,
            None,
            call(
                "submit_contribution",
                json!({"contribution_b64": contrib_b64}),
            ),
        )
        .await,
    );
    assert_eq!(sub2["status"], "applied");
    let e_id = sub2["nodeIds"][0].as_str().unwrap().to_owned();

    let st = data(
        &rpc(
            &mut w.app,
            None,
            call(
                "get_contribution_status",
                json!({"contribution_id": "mcp-c1"}),
            ),
        )
        .await,
    );
    assert_eq!(st["status"], "applied");

    let qg = data(
        &rpc(
            &mut w.app,
            None,
            call("query_graph", json!({"text": "zero tokens"})),
        )
        .await,
    );
    assert!(qg["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["id"] == c_id));

    let gn = data(
        &rpc(
            &mut w.app,
            None,
            call("get_graph_node", json!({"node_id": c_id})),
        )
        .await,
    );
    assert_eq!(gn["node"]["id"], c_id);
    assert!(!gn["edges"].as_array().unwrap().is_empty());

    let ge = data(&rpc(&mut w.app, None, call("query_graph_edges", json!({}))).await);
    assert_eq!(ge["edges"].as_array().unwrap().len(), 2);

    let paths = data(
        &rpc(
            &mut w.app,
            None,
            call("graph_paths", json!({"from": e_id, "to": q_id})),
        )
        .await,
    );
    assert!(!paths["path"].as_array().unwrap().is_empty());

    let cs = data(
        &rpc(
            &mut w.app,
            None,
            call("graph_changed_since", json!({"revision": 0})),
        )
        .await,
    );
    assert!(!cs["changes"].as_array().unwrap().is_empty());

    let act = data(&rpc(&mut w.app, None, call("graph_activity", json!({}))).await);
    assert!(!act["items"].as_array().unwrap().is_empty());

    let health = data(&rpc(&mut w.app, None, call("graph_health", json!({}))).await);
    assert!(health.is_object());

    let view = data(
        &rpc(
            &mut w.app,
            None,
            call("render_view", json!({"view": "prd"})),
        )
        .await,
    );
    assert!(view["markdown"].is_string());

    // 3. Switch active project to p2: graph tools now see only p2.
    set_active(&mut w.app, Some(&p2)).await;
    let who2 = data(&rpc(&mut w.app, None, call("whoami", json!({}))).await);
    assert_eq!(who2["project"]["id"], p2.as_str());
    assert_eq!(who2["project"]["title"], "Second active project");

    let qg2 = data(&rpc(&mut w.app, None, call("query_graph", json!({}))).await);
    assert_eq!(qg2["nodes"], json!([]));

    let sub_p2 = data(
        &rpc(
            &mut w.app,
            None,
            call(
                "submit_contribution",
                json!({
                    "contribution": {
                        "contributionId": "p2-c1",
                        "nodes": [{"type": "claim", "title": "Isolated in p2", "body": "ok", "provenance": source()}]
                    }
                }),
            ),
        )
        .await,
    );
    assert_eq!(sub_p2["status"], "applied");
    let qg2_after = data(&rpc(&mut w.app, None, call("query_graph", json!({}))).await);
    assert_eq!(qg2_after["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(qg2_after["nodes"][0]["title"], "Isolated in p2");

    // 4. Clearing active project blocks subsequent MCP calls.
    set_active(&mut w.app, None).await;
    assert_eq!(
        code(&rpc(&mut w.app, None, call("whoami", json!({}))).await),
        "NO_ACTIVE_PROJECT"
    );
    assert_eq!(
        code(&rpc(&mut w.app, None, call("query_graph", json!({}))).await),
        "NO_ACTIVE_PROJECT"
    );

    // 5. Deleting an active project clears active_project_id, and archiving blocks writes.
    set_active(&mut w.app, Some(&p2)).await;
    let r = w
        .app
        .post(&format!("/v1/projects/{p2}/archive"), json!({}))
        .await;
    assert_eq!(r.status, 200);
    // Archived project reads succeed, writes return PROJECT_ARCHIVED.
    assert_eq!(
        data(&rpc(&mut w.app, None, call("query_graph", json!({}))).await)["nodes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        code(
            &rpc(
                &mut w.app,
                None,
                call(
                    "submit_contribution",
                    json!({"contribution": {"contributionId": "late", "nodes": []}}),
                ),
            )
            .await
        ),
        "PROJECT_ARCHIVED"
    );

    let r = w
        .app
        .call(
            "DELETE",
            &format!("/v1/projects/{p2}"),
            Some(json!({"confirmName": "Second active project"})),
        )
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(
        code(&rpc(&mut w.app, None, call("whoami", json!({}))).await),
        "NO_ACTIVE_PROJECT"
    );
}

#[tokio::test]
async fn mcp_graph_query_results_are_fitted_and_continue() {
    let mut w = World::new().await;
    set_active(&mut w.app, Some(&w.p.clone())).await;

    // 60 claims of ~1.2 KB each (> 24 KB together), contributed through the tool without project_id.
    let nodes: Vec<Value> = (0..60)
        .map(|i| {
            json!({
                "type": "claim",
                "title": format!("Budget claim number {i:03} about topic{i}"),
                "body": format!("{} {i}", "lorem ".repeat(200)),
                "provenance": source()
            })
        })
        .collect();
    let r = rpc(
        &mut w.app,
        None,
        call(
            "submit_contribution",
            json!({"contribution": {"contributionId": "budget-1", "nodes": nodes}}),
        ),
    )
    .await;
    assert_eq!(
        data(&r)["status"],
        "applied",
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..40 {
        let mut args = json!({"types": ["claim"], "limit": 300});
        if let Some(c) = &cursor {
            args["cursor"] = c.clone().into();
        }
        let r = rpc(&mut w.app, None, call("query_graph", args)).await;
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
    let unique: HashSet<_> = seen.iter().collect();
    assert_eq!((seen.len(), unique.len()), (60, 60));

    // Text search trims bodies.
    let r = rpc(
        &mut w.app,
        None,
        call(
            "query_graph",
            json!({"text": "lorem budget claim", "limit": 3}),
        ),
    )
    .await;
    let first = &data(&r)["nodes"][0];
    assert_eq!(first["bodyTruncated"], true);
    assert_eq!(first["body"].as_str().unwrap().len(), 300);

    // Invalid input produces a tool validation error, not a JSON-RPC error.
    let r = rpc(&mut w.app, None, call("query_graph", json!({"limit": 0}))).await;
    let j = r.json();
    assert_eq!(j["result"]["isError"], true);
    assert_eq!(
        j["result"]["content"][0]["text"],
        "Input validation error: Invalid arguments for tool query_graph: limit: Too small: expected number to be >=1"
    );
}

/// Contributes `count` claims of about `body` bytes and returns their ids.
async fn claims(w: &mut World, count: usize, body: usize) -> Vec<String> {
    set_active(&mut w.app, Some(&w.p.clone())).await;
    let nodes: Vec<Value> = (0..count)
        .map(|i| {
            json!({"type": "claim", "title": format!("Claim number {i:03} on topic{i}"),
                "body": format!("{} {i}", "x".repeat(body)), "provenance": source()})
        })
        .collect();
    let args = json!({"contribution": {"contributionId": "overview", "nodes": nodes}});
    let r = data(&rpc(&mut w.app, None, call("submit_contribution", args)).await);
    let ids = r["nodeIds"].as_array().unwrap();
    ids.iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

async fn tool(w: &mut World, name: &str, args: Value) -> Resp {
    rpc(&mut w.app, None, call(name, args)).await
}

#[tokio::test]
async fn mcp_graph_skeleton_and_lifecycle_reads() {
    let mut w = World::new().await;
    claims(&mut w, 60, 1000).await;

    let full = data(&tool(&mut w, "query_graph", json!({"limit": 60})).await);
    let named = json!({"limit": 60, "fields": "full"});
    assert_eq!(data(&tool(&mut w, "query_graph", named).await), full);

    let lean = json!({"limit": 60, "fields": "skeleton"});
    let lean = data(&tool(&mut w, "query_graph", lean).await);
    let nodes = lean["nodes"].as_array().unwrap();
    assert!(nodes.len() > full["nodes"].as_array().unwrap().len());
    // The skeleton keys; a claim without a namespace leaves that one out.
    assert_eq!(nodes[0].as_object().unwrap().len(), 9);
    assert!(nodes[0].get("body").is_none());
    assert_eq!(lean["edges"], json!([]));
    let found = json!({"text": "topic7", "fields": "skeleton"});
    let found = data(&tool(&mut w, "query_graph", found).await);
    assert!(found["nodes"][0].get("body").is_none(), "{found}");

    let both = json!({"fields": "skeleton", "incident_edges": true});
    assert_eq!(
        code(&tool(&mut w, "query_graph", both).await),
        "invalid_query"
    );
    for (lifecycle, count) in [("active", 5), ("superseded", 0), ("merged_into", 0)] {
        let args = json!({"limit": 5, "lifecycles": [lifecycle]});
        let got = data(&tool(&mut w, "query_graph", args).await);
        assert_eq!(got["nodes"].as_array().unwrap().len(), count, "{lifecycle}");
    }
    for args in [
        json!({"lifecycles": []}),
        json!({"lifecycles": vec!["active"; 11]}),
        // A misspelt one would find nothing and say nothing.
        json!({"lifecycles": ["merged"]}),
        json!({"fields": "all"}),
    ] {
        let message = fail(&tool(&mut w, "query_graph", args.clone()).await);
        assert!(
            message.as_str().unwrap().contains("Input validation"),
            "{args}"
        );
    }
}

#[tokio::test]
async fn mcp_graph_several_nodes_at_once() {
    let mut w = World::new().await;
    let ids = claims(&mut w, 12, 4000).await;
    let missing = "019a4000-0000-7000-8000-000000000999";

    let args = json!({"node_ids": [ids[1], missing, ids[0]]});
    let got = data(&tool(&mut w, "get_graph_node", args).await);
    let alone = data(&tool(&mut w, "get_graph_node", json!({"node_id": ids[1]})).await);
    assert_eq!(got["nodes"][0], alone);
    assert_eq!(got["nodes"][1]["node"]["id"], ids[0].as_str());
    assert_eq!(got["notFound"], json!([missing]));
    assert_eq!(
        (&got["truncated"], &got["remaining"]),
        (&json!(false), &json!([]))
    );

    // More than the budget: what is left out is named, and asking again ends.
    let mut ask = ids.clone();
    let mut seen = Vec::new();
    while !ask.is_empty() {
        let r = tool(&mut w, "get_graph_node", json!({"node_ids": ask})).await;
        let text = r.json()["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .len();
        assert!(text <= 24_700, "{text}");
        let d = data(&r);
        let page = d["nodes"].as_array().unwrap();
        assert!(!page.is_empty());
        seen.extend(
            page.iter()
                .map(|n| n["node"]["id"].as_str().unwrap().to_owned()),
        );
        ask = serde_json::from_value(d["remaining"].clone()).unwrap();
        assert_eq!(d["truncated"], !ask.is_empty());
    }
    assert_eq!(seen, ids);

    for args in [
        json!({}),
        json!({"node_id": ids[0], "node_ids": [ids[1]]}),
        json!({"node_ids": [ids[0]], "edge_cursor": ids[1]}),
    ] {
        let got = code(&tool(&mut w, "get_graph_node", args.clone()).await);
        assert_eq!(got, "INVALID_REQUEST", "{args}");
    }
    for args in [
        json!({"node_ids": []}),
        json!({"node_ids": vec![missing; 51]}),
        json!({"node_ids": ["nope"]}),
    ] {
        let message = fail(&tool(&mut w, "get_graph_node", args.clone()).await);
        assert!(
            message.as_str().unwrap().contains("Input validation"),
            "{args}"
        );
    }
    let health = data(&tool(&mut w, "graph_health", json!({})).await);
    assert_eq!(health["totals"]["storedRevisions"]["nodes"], 12);
}
