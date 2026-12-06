//! `/mcp` and `/mcp/p/<id>` with the graph tools (ticket 4a). The golden MCP fixtures are replayed
//! against the real router: first the protocol cases, then every graph tool over the scenario of the
//! REST tests (`common::world`). A tool result carries its payload as JSON text; both sides are
//! parsed before the shape comparison. Board and journal tools are ticket 4b.

mod common;
use axum::{
    body::{Body, Bytes},
    http::{header, Method, Request},
};
use common::{world::*, *};
use serde_json::{json, Value};
use std::time::Duration;

const NIL: &str = "00000000-0000-0000-0000-000000000000";
const MAX: &str = "ffffffff-ffff-ffff-ffff-ffffffffffff";
const GRAPH_TOOLS: [&str; 14] = [
    "list_projects",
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
];

/// The `Authorization` a replayed fixture carries.
enum Auth<'a> {
    /// `Bearer <token>` with this token.
    Token(&'a str),
    /// This whole header value.
    Raw(&'a str),
    None,
}

fn filler(raw: &str) -> Vec<u8> {
    match raw
        .strip_prefix('<')
        .and_then(|r| r.strip_suffix(" bytes>"))
        .and_then(|n| n.parse().ok())
    {
        Some(n) => vec![b'x'; n],
        None => raw.as_bytes().to_vec(),
    }
}

/// The request of a fixture (`mcp/protocol/x`, `mcp/tools/x`) with ids bound and the credentials
/// of `auth`; `patch` may edit the JSON body first.
fn build(
    app: &mut TestApp,
    name: &str,
    auth: &Auth,
    patch: impl FnOnce(&mut Value),
) -> Request<Body> {
    let fx = fixture(name);
    let req = &fx["request"];
    let path = app.resolve(req["path"].as_str().unwrap());
    let mut b = Request::builder()
        .method(Method::from_bytes(req["method"].as_str().unwrap().as_bytes()).unwrap())
        .uri(path);
    let mut host = HOST.to_owned();
    for (k, v) in req["headers"].as_object().into_iter().flatten() {
        let v = v.as_str().unwrap();
        match k.as_str() {
            "host" => host = v.to_owned(),
            "authorization" => match auth {
                Auth::Token(t) => b = b.header(header::AUTHORIZATION, format!("Bearer {t}")),
                Auth::Raw(h) => b = b.header(header::AUTHORIZATION, *h),
                Auth::None => panic!("{name}: the fixture carries a token, the test gave none"),
            },
            _ => b = b.header(k.as_str(), v),
        }
    }
    b = b.header(header::HOST, host);
    let body = if let Some(v) = req.get("body") {
        let mut v: Value = serde_json::from_str(&app.resolve(&v.to_string())).unwrap();
        patch(&mut v);
        Body::from(v.to_string())
    } else if let Some(raw) = req.get("raw_body").and_then(Value::as_str) {
        Body::from(filler(raw))
    } else {
        Body::empty()
    };
    b.body(body).unwrap()
}

/// Replaces a tool result's JSON text by the value it holds, so the shape check sees inside it.
fn open_text(body: &mut Value) {
    if let Some(text) = body["result"]["content"][0]["text"].as_str() {
        if let Ok(inner) = serde_json::from_str::<Value>(text) {
            body["result"]["content"][0]["text"] = inner;
        }
    }
}

/// Sends the fixture and checks status and body shape against it.
async fn replay(app: &mut TestApp, name: &str, auth: Auth<'_>) -> Resp {
    replay_with(app, name, auth, |_| {}).await
}

/// Captured timestamps are literal in some fixtures; any ISO time stands for them.
fn scrub_ts(v: &mut Value) {
    match v {
        Value::String(s) if cboard_core::time::Timestamp::parse(s).is_ok() => *s = "<ts>".into(),
        Value::Array(a) => a.iter_mut().for_each(scrub_ts),
        Value::Object(o) => o.values_mut().for_each(scrub_ts),
        _ => {}
    }
}

/// The revision a listing prints is the state of the capture, not of this scenario.
fn scrub_revision(v: &mut Value) {
    match v {
        Value::String(s) if s.contains("Graph revision: ") => {
            let (head, tail) = s.split_once("Graph revision: ").unwrap();
            let rest = tail.trim_start_matches(|c: char| c.is_ascii_digit());
            *s = format!("{head}Graph revision: #{rest}");
        }
        Value::Array(a) => a.iter_mut().for_each(scrub_revision),
        Value::Object(o) => o.values_mut().for_each(scrub_revision),
        _ => {}
    }
}

/// `graph_changed_since` cursors read `<head>:<offset>`; the head of the capture is not this
/// scenario's, so only the offset must agree.
fn align_cursor(want: &mut Value, got: &Value) {
    let split = |v: &Value| {
        let (h, o) = v.as_str()?.split_once(':')?;
        Some((h.parse::<u64>().ok()?, o.parse::<u64>().ok()?))
    };
    if let (Some(w), Some(g)) = (split(&want["nextCursor"]), split(&got["nextCursor"])) {
        assert_eq!(w.1, g.1, "cursor offset");
        want["nextCursor"] = got["nextCursor"].clone();
    }
}

/// Moves the text of a tool result out of the body (leaving `"text"` behind).
fn take_text(body: &mut Value) -> Option<String> {
    let slot = body.pointer_mut("/result/content/0/text")?;
    let text = slot.as_str()?.to_owned();
    *slot = "text".into();
    Some(text)
}

async fn replay_with(
    app: &mut TestApp,
    name: &str,
    auth: Auth<'_>,
    patch: impl FnOnce(&mut Value),
) -> Resp {
    let req = build(app, name, &auth, patch);
    let resp = app.send(req).await;
    let want = fixture(name)["response"].clone();
    assert_eq!(
        resp.status as u64,
        want["status"].as_u64().unwrap(),
        "{name}: status; body {}",
        String::from_utf8_lossy(&resp.body)
    );
    if want["body_format"] == "json" {
        let mut got: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| {
            panic!("{name}: not JSON: {}", String::from_utf8_lossy(&resp.body))
        });
        let mut want_body = want["body"].clone();
        let (want_text, got_text) = (take_text(&mut want_body), take_text(&mut got));
        app.shape_check(name, &want_body, &got);
        // The guide quotes a literal `<uuid>` that the placeholder binder would replace: equal as is.
        if name.contains("graph_guide") {
            let parse =
                |t: &Option<String>| serde_json::from_str::<Value>(t.as_deref().unwrap()).unwrap();
            assert_eq!(parse(&got_text), parse(&want_text), "{name}");
            return resp;
        }
        // The payload is compared on its own: arrays of the envelope do not loosen it.
        match (want_text, got_text) {
            (Some(w), Some(g)) => match serde_json::from_str::<Value>(&w) {
                Ok(mut wj) => {
                    let gj: Value = serde_json::from_str(&g)
                        .unwrap_or_else(|_| panic!("{name}: result text is not JSON: {g}"));
                    scrub_ts(&mut wj);
                    let mut gj = gj;
                    scrub_revision(&mut wj);
                    scrub_revision(&mut gj);
                    if let (Some(w), Some(g)) = (wj.get_mut("data"), gj.get("data")) {
                        align_cursor(w, g);
                    }
                    app.shape_check(name, &wj, &gj);
                }
                Err(_) => assert_eq!(app.resolve(&w), g, "{name}: result text"),
            },
            (None, None) => {}
            (w, g) => panic!("{name}: result text {w:?} against {g:?}"),
        }
    } else if want["body_format"] == "empty" {
        assert!(resp.body.is_empty(), "{name}: body {:?}", resp.body);
    }
    resp
}

/// A protocol fixture must come back exactly (ids inside strings bound): these answers hold no
/// data of the project.
async fn replay_exact(app: &mut TestApp, name: &str, auth: Auth<'_>) {
    let req = build(app, name, &auth, |_| {});
    let resp = app.send(req).await;
    let want = fixture(name)["response"].clone();
    assert_eq!(
        resp.status as u64,
        want["status"].as_u64().unwrap(),
        "{name}: status"
    );
    if want["body_format"] == "json" {
        let text = app.resolve(&want["body"].to_string());
        let (mut want_body, mut got): (Value, Value) =
            (serde_json::from_str(&text).unwrap(), resp.json());
        // A tool's text holds JSON: compare the data, not its spelling.
        open_text(&mut want_body);
        open_text(&mut got);
        assert_eq!(got, want_body, "{name}");
    } else {
        assert!(resp.body.is_empty(), "{name}: body {:?}", resp.body);
    }
}

/// `<uuid#51>` and `<uuid#52>` of a captured schema are the nil and the max UUID of zod's pattern.
fn unplaceholder(v: &Value) -> Value {
    serde_json::from_str(
        &v.to_string()
            .replace("<uuid#51>", NIL)
            .replace("<uuid#52>", MAX),
    )
    .unwrap()
}

/// `tools/list`: every tool served equals the captured one (description, schema, annotations), in
/// the captured order.
fn check_tool_list(name: &str, resp: &Resp) {
    let captured = unplaceholder(&fixture(name)["response"]["body"]["result"]["tools"]);
    let served = resp.json()["result"]["tools"].clone();
    let served = served.as_array().unwrap();
    assert_eq!(
        served.len(),
        GRAPH_TOOLS.len(),
        "{name}: the graph tools (board tools: 4b)"
    );
    let mut at = 0;
    for tool in served {
        let n = tool["name"].as_str().unwrap();
        let pos = captured
            .as_array()
            .unwrap()
            .iter()
            .position(|t| t["name"] == n)
            .unwrap_or_else(|| panic!("{name}: unknown tool {n}"));
        assert!(pos >= at, "{name}: {n} is out of order");
        at = pos;
        assert_eq!(tool, &captured[pos], "{name}: tool {n}");
    }
    let names: Vec<&str> = served.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, GRAPH_TOOLS);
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
    // tools/list is the graph subset of the captured list.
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

/// `tools/call` as a JSON-RPC request body.
fn call(name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
}

async fn rpc(app: &mut TestApp, token: Option<&str>, body: Value) -> Resp {
    let mut b = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, HOST)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    app.send(b.body(Body::from(body.to_string())).unwrap())
        .await
}

/// The JSON a successful tool call carries.
fn data(r: &Resp) -> Value {
    let j = r.json();
    assert_eq!(r.status, 200, "{j}");
    assert!(j["result"]["isError"].is_null(), "{j}");
    let text = j["result"]["content"][0]["text"].as_str().unwrap();
    let wrapped: Value = serde_json::from_str(text).unwrap();
    assert_eq!(wrapped["untrusted"], true);
    wrapped["data"].clone()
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
