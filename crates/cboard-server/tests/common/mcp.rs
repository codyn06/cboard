//! Replay of the golden MCP fixtures against the real router, shared by the graph, board and
//! journal tool tests. A tool result carries its payload as JSON text; both sides are parsed
//! before the shape comparison.

use super::*;
use axum::{
    body::Body,
    http::{header, Method, Request},
};
use serde_json::{json, Value};

pub const NIL: &str = "00000000-0000-0000-0000-000000000000";
pub const MAX: &str = "ffffffff-ffff-ffff-ffff-ffffffffffff";

/// The `Authorization` a replayed fixture carries.
pub enum Auth<'a> {
    /// `Bearer <token>` with this token.
    Token(&'a str),
    /// This whole header value.
    Raw(&'a str),
    None,
}

pub fn filler(raw: &str) -> Vec<u8> {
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
pub fn build(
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
pub fn open_text(body: &mut Value) {
    if let Some(text) = body["result"]["content"][0]["text"].as_str() {
        if let Ok(inner) = serde_json::from_str::<Value>(text) {
            body["result"]["content"][0]["text"] = inner;
        }
    }
}

/// Sends the fixture and checks status and body shape against it.
pub async fn replay(app: &mut TestApp, name: &str, auth: Auth<'_>) -> Resp {
    replay_with(app, name, auth, |_| {}).await
}

/// Captured timestamps are literal in some fixtures; any ISO time stands for them.
pub fn scrub_ts(v: &mut Value) {
    match v {
        Value::String(s) if cboard_core::time::Timestamp::parse(s).is_ok() => *s = "<ts>".into(),
        Value::Array(a) => a.iter_mut().for_each(scrub_ts),
        Value::Object(o) => o.values_mut().for_each(scrub_ts),
        _ => {}
    }
}

/// The revision a listing prints is the state of the capture, not of this scenario.
pub fn scrub_revision(v: &mut Value) {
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
pub fn align_cursor(want: &mut Value, got: &Value) {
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
pub fn take_text(body: &mut Value) -> Option<String> {
    let slot = body.pointer_mut("/result/content/0/text")?;
    let text = slot.as_str()?.to_owned();
    *slot = "text".into();
    Some(text)
}

pub async fn replay_with(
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
pub async fn replay_exact(app: &mut TestApp, name: &str, auth: Auth<'_>) {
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
pub fn unplaceholder(v: &Value) -> Value {
    serde_json::from_str(
        &v.to_string()
            .replace("<uuid#51>", NIL)
            .replace("<uuid#52>", MAX),
    )
    .unwrap()
}

/// `tools/call` as a JSON-RPC request body.
pub fn call(name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
}

pub async fn rpc(app: &mut TestApp, token: Option<&str>, body: Value) -> Resp {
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
pub fn data(r: &Resp) -> Value {
    let j = r.json();
    assert_eq!(r.status, 200, "{j}");
    assert!(j["result"]["isError"].is_null(), "{j}");
    let text = j["result"]["content"][0]["text"].as_str().unwrap();
    let wrapped: Value = serde_json::from_str(text).unwrap();
    assert_eq!(wrapped["untrusted"], true);
    wrapped["data"].clone()
}

/// The `{code, message}` of a failed tool call (a plain string when the SDK's validation spoke).
pub fn fail(r: &Resp) -> Value {
    let j = r.json();
    assert_eq!(r.status, 200, "{j}");
    assert_eq!(j["result"]["isError"], true, "{j}");
    let text = j["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

/// Sets the active open project on the server (`POST /v1/session/active-project`).
pub async fn set_active(app: &mut TestApp, project_id: Option<&str>) {
    let r = app
        .post(
            "/v1/session/active-project",
            json!({ "project_id": project_id }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
}

/// `fail(r)["code"]`.
pub fn code(r: &Resp) -> String {
    fail(r)["code"].as_str().unwrap_or_default().to_owned()
}
