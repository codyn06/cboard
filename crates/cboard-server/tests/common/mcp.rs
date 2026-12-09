//! Helpers shared by the graph, board and journal MCP tool tests: JSON-RPC calls and the
//! unwrapping of a tool result.

use super::*;
use axum::{
    body::Body,
    http::{header, Request},
};
use serde_json::{json, Value};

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
