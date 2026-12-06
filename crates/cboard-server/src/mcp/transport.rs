//! `POST /mcp` and `POST /mcp/p/<project>`: the Streamable HTTP transport (stateless, JSON responses,
//! no SSE, no session id) and the JSON-RPC layer of the MCP SDK it replaces. Order of checks as in
//! packages/mcp/src/index.ts: Host/Origin, token, method, (tokenless: body limits, protected
//! tools, batches), then the SDK's header and message checks.

use super::{auth, prompts, tools_graph, INSTRUCTIONS_TEXT};
use crate::{
    app::AppState,
    errors::{json_response, ApiError},
    routes::graph::{challenge_response, guard},
};
use axum::{
    body::{to_bytes, Body, Bytes},
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, Response, StatusCode},
};
use cboard_core::graph::contribution::is_zod_uuid;
use cboard_storage::access::Principal;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

/// Largest tokenless body.
pub const ANONYMOUS_BODY_LIMIT: usize = 1024 * 1024;
/// The SDK reads authenticated bodies with raw-body's default limit.
const BODY_LIMIT: usize = 4 * 1024 * 1024;
/// Longest a tokenless body may take to arrive.
pub const ANONYMOUS_BODY_TIMEOUT: Duration = Duration::from_secs(10);

const SUPPORTED_VERSIONS: [&str; 5] = [
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];
const LATEST_VERSION: &str = SUPPORTED_VERSIONS[0];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const TRANSPORT_ERROR: i64 = -32000;

/// The project of an MCP path: `Some(None)` for `/mcp`, `Some(Some(id))` for `/mcp/p/<uuid>` (lower
/// case), `None` for anything else (`/mcp/` and `/mcp/p/nope` are not MCP endpoints).
pub fn route(path: &str) -> Option<Option<String>> {
    if path == "/mcp" {
        return Some(None);
    }
    let id = path.strip_prefix("/mcp/p/")?;
    is_zod_uuid(id).then(|| Some(id.to_ascii_lowercase()))
}

/// An error of the SDK transport: a JSON-RPC error with a null id.
fn sdk_error(status: u16, code: i64, message: impl Into<String>) -> Response<Body> {
    sdk_json(
        status,
        &json!({"jsonrpc": "2.0", "error": {"code": code, "message": message.into()}, "id": null}),
    )
}

fn sdk_json(status: u16, body: &Value) -> Response<Body> {
    let mut res = Response::new(Body::from(body.to_string()));
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    res
}

fn api_error(status: u16, code: &'static str, message: &str) -> Response<Body> {
    challenge_response(ApiError::new(status, code, message))
}

enum Input {
    Parsed(Value),
    Raw(Bytes),
}

pub async fn respond(
    st: &Arc<AppState>,
    parts: &Parts,
    body: Body,
    project: Option<String>,
) -> Response<Body> {
    if let Some(refusal) = guard(&parts.headers, &st.allowed_origins) {
        return refusal;
    }
    let principal = match auth::resolve(st, &parts.headers, project).await {
        Ok(p) => p,
        Err(e) => return challenge_response(e),
    };
    if parts.method != Method::POST {
        return json_response(405, &json!({"code": "METHOD_NOT_ALLOWED"}), &[]);
    }
    let input = if principal == Principal::Anonymous {
        // A tokenless caller may only read public projects: the body is read here (bounded in
        // size and time) to see which tool it calls.
        let declared = declared_length(&parts.headers);
        if declared.is_some_and(|n| n > ANONYMOUS_BODY_LIMIT) {
            return api_error(413, "SIZE_LIMIT", "Too large.");
        }
        let read = to_bytes(body, ANONYMOUS_BODY_LIMIT);
        let bytes = match tokio::time::timeout(st.mcp_body_timeout, read).await {
            Err(_) => return api_error(408, "REQUEST_TIMEOUT", "Request body took too long."),
            // shortcut: any read failure is reported as too large (as app::Call::raw_body does).
            Ok(Err(_)) => return api_error(413, "SIZE_LIMIT", "Too large."),
            Ok(Ok(b)) => b,
        };
        let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
            return api_error(400, "INVALID_JSON", "Invalid JSON.");
        };
        if auth::calls_protected_tool(&parsed) {
            return api_error(401, "invalid_token", "invalid_token");
        }
        // One message per tokenless request.
        if parsed.is_array() {
            return api_error(400, "BATCH_NOT_ALLOWED", "Send one message per request.");
        }
        Input::Parsed(parsed)
    } else {
        if declared_length(&parts.headers).is_some_and(|n| n > BODY_LIMIT) {
            return api_error(413, "SIZE_LIMIT", "Too large.");
        }
        match to_bytes(body, BODY_LIMIT).await {
            Ok(b) => Input::Raw(b),
            Err(_) => return api_error(413, "SIZE_LIMIT", "Too large."),
        }
    };
    post(st, principal, &parts.headers, input).await
}

fn declared_length(headers: &HeaderMap) -> Option<usize> {
    headers
        .get(header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

fn header_text(headers: &HeaderMap, name: header::HeaderName) -> String {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join(", ")
}

/// One JSON-RPC message of a request body.
enum Message {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// A notification or a response from the client: nothing to answer.
    Silent,
}

fn classify(v: &Value) -> Option<Message> {
    let obj = v
        .as_object()
        .filter(|o| o.get("jsonrpc") == Some(&json!("2.0")))?;
    let id = obj.get("id").filter(|i| i.is_string() || i.is_number());
    match (obj.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) => Some(Message::Request {
            id: id.clone(),
            method: method.to_owned(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (Some(_), None) => Some(Message::Silent),
        (None, Some(_)) if obj.contains_key("result") || obj.contains_key("error") => {
            Some(Message::Silent)
        }
        _ => None,
    }
}

async fn post(
    st: &Arc<AppState>,
    principal: Principal,
    headers: &HeaderMap,
    input: Input,
) -> Response<Body> {
    let accept = header_text(headers, header::ACCEPT);
    if !(accept.contains("application/json") && accept.contains("text/event-stream")) {
        return sdk_error(
            406,
            TRANSPORT_ERROR,
            "Not Acceptable: Client must accept both application/json and text/event-stream",
        );
    }
    if !header_text(headers, header::CONTENT_TYPE).contains("application/json") {
        return sdk_error(
            415,
            TRANSPORT_ERROR,
            "Unsupported Media Type: Content-Type must be application/json",
        );
    }
    let body = match input {
        Input::Parsed(v) => v,
        Input::Raw(bytes) => match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => return sdk_error(400, PARSE_ERROR, "Parse error: Invalid JSON"),
        },
    };
    let batch = body.is_array();
    let raw: Vec<Value> = match body {
        Value::Array(a) => a,
        one => vec![one],
    };
    let Some(messages) = raw.iter().map(classify).collect::<Option<Vec<_>>>() else {
        return sdk_error(400, PARSE_ERROR, "Parse error: Invalid JSON-RPC message");
    };
    let initializing = messages
        .iter()
        .any(|m| matches!(m, Message::Request { method, .. } if method == "initialize"));
    if initializing && messages.len() > 1 {
        return sdk_error(
            400,
            INVALID_REQUEST,
            "Invalid Request: Only one initialization request is allowed",
        );
    }
    if !initializing {
        if let Some(v) = headers
            .get("mcp-protocol-version")
            .and_then(|v| v.to_str().ok())
            .filter(|v| !SUPPORTED_VERSIONS.contains(v))
        {
            return sdk_error(
                400,
                TRANSPORT_ERROR,
                format!(
                    "Bad Request: Unsupported protocol version: {v} (supported versions: {})",
                    SUPPORTED_VERSIONS.join(", ")
                ),
            );
        }
    }
    let mut responses = Vec::new();
    for m in messages {
        if let Message::Request { id, method, params } = m {
            let reply = match dispatch(st, &principal, &method, &params).await {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err((code, message)) => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
                }
            };
            responses.push(reply);
        }
    }
    if responses.is_empty() {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::ACCEPTED;
        return res;
    }
    sdk_json(
        200,
        &if batch {
            Value::Array(responses)
        } else {
            responses.remove(0)
        },
    )
}

type RpcResult = Result<Value, (i64, String)>;

async fn dispatch(
    st: &Arc<AppState>,
    principal: &Principal,
    method: &str,
    params: &Value,
) -> RpcResult {
    match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().ok_or((
                INVALID_PARAMS,
                "Invalid params: protocolVersion must be a string".to_owned(),
            ))?;
            let version = SUPPORTED_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&LATEST_VERSION);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": true}, "prompts": {"listChanged": true}},
                "serverInfo": {"name": "cboard", "version": "0.1.0"},
                "instructions": INSTRUCTIONS_TEXT,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools_graph::definitions()})),
        "tools/call" => {
            let name = params["name"].as_str().ok_or((
                INVALID_PARAMS,
                "Invalid params: name must be a string".to_owned(),
            ))?;
            let def = tools_graph::find(name)
                .ok_or_else(|| (INVALID_PARAMS, format!("Tool {name} not found")))?;
            Ok(tools_graph::call(st, principal.clone(), def, &params["arguments"]).await)
        }
        "prompts/list" => Ok(json!({"prompts": prompts::list()})),
        "prompts/get" => prompts::get(params).map_err(|m| (INVALID_PARAMS, m)),
        _ => Err((METHOD_NOT_FOUND, "Method not found".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_graph_routes() {
        let id = "019A4000-0000-7000-8000-0000000000AA";
        assert_eq!(route("/mcp"), Some(None));
        assert_eq!(
            route(&format!("/mcp/p/{id}")),
            Some(Some(id.to_ascii_lowercase()))
        );
        for p in [
            "/mcp/",
            "/mcp/p/",
            "/mcp/p/nope",
            "/mcpx",
            "/mcp/p/019a4000-0000-7000-8000-0000000000aa/",
        ] {
            assert_eq!(route(p), None, "{p}");
        }
    }

    #[test]
    fn mcp_graph_message_kinds() {
        let kind = |v: Value| match classify(&v) {
            Some(Message::Request { .. }) => "request",
            Some(Message::Silent) => "silent",
            None => "invalid",
        };
        assert_eq!(
            kind(json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})),
            "request"
        );
        assert_eq!(
            kind(json!({"jsonrpc": "2.0", "id": "a", "method": "ping"})),
            "request"
        );
        assert_eq!(
            kind(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
            "silent"
        );
        assert_eq!(
            kind(json!({"jsonrpc": "2.0", "id": 1, "result": {}})),
            "silent"
        );
        assert_eq!(kind(json!({"hello": "world"})), "invalid");
        assert_eq!(
            kind(json!({"jsonrpc": "1.0", "id": 1, "method": "ping"})),
            "invalid"
        );
        assert_eq!(
            kind(json!({"jsonrpc": "2.0", "id": null, "method": "ping"})),
            "silent"
        );
        assert_eq!(kind(json!("ping")), "invalid");
    }
}
