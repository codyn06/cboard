//! `POST /mcp`: stateless Streamable HTTP transport (JSON responses, no SSE, no session id)
//! for the local MCP endpoint. No bearer tokens are required; localhost `Host` and `Origin` checks
//! guard against cross-origin DNS-rebinding from external browser tabs. A request runs against the
//! project named by `/mcp/p/<uuid>` or `X-Cboard-Project`, else the project open in the window
//! (`tools_graph::Binding`).

use super::{prompts, tools_graph, INSTRUCTIONS_TEXT};
use crate::{app::AppState, errors::json_response, routes::graph::guard};
use axum::{
    body::{to_bytes, Body},
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, Response, StatusCode},
};
use cboard_storage::access::Principal;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

/// Fixed UUID identifying the local tokenless MCP agent across restarts.
pub const LOCAL_MCP_AGENT_ID: &str = "00000000-0000-7000-8000-000000000001";
/// Maximum `/mcp` request body size (4 MiB).
const BODY_LIMIT: usize = 4 * 1024 * 1024;
/// Longest a `/mcp` request body may take to arrive before returning 408.
pub const BODY_TIMEOUT: Duration = Duration::from_secs(10);

pub const SUPPORTED_VERSIONS: [&str; 5] = [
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

/// `/mcp` and `/mcp/p/<uuid>` (a request bound to one project) are served; trailing slashes and
/// other ids are not MCP endpoints.
pub fn route(path: &str) -> bool {
    path == "/mcp" || tools_graph::project_in_path(path).is_some()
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

fn transport_error(status: u16, code: &'static str, message: &str) -> Response<Body> {
    json_response(
        status,
        &json!({ "error": { "code": code, "message": message } }),
        &[],
    )
}

pub async fn respond(st: &Arc<AppState>, parts: &Parts, body: Body) -> Response<Body> {
    if let Some(refusal) = guard(&parts.headers, &st.allowed_origins) {
        return refusal;
    }
    if parts.method != Method::POST {
        return json_response(405, &json!({"code": "METHOD_NOT_ALLOWED"}), &[]);
    }
    if declared_length(&parts.headers).is_some_and(|n| n > BODY_LIMIT) {
        return transport_error(413, "SIZE_LIMIT", "Too large.");
    }
    let read = to_bytes(body, BODY_LIMIT);
    let bytes = match tokio::time::timeout(st.mcp_body_timeout, read).await {
        Err(_) => {
            return transport_error(408, "REQUEST_TIMEOUT", "Request body took too long.");
        }
        Ok(Err(_)) => return transport_error(413, "SIZE_LIMIT", "Too large."),
        Ok(Ok(b)) => b,
    };
    let principal = Principal::LocalAgent {
        id: LOCAL_MCP_AGENT_ID.to_owned(),
        user_id: st.local_user.clone(),
    };
    post(st, principal, parts.uri.path(), &parts.headers, &bytes).await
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
    path: &str,
    headers: &HeaderMap,
    bytes: &[u8],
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
    let body: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(_) => return sdk_error(400, PARSE_ERROR, "Parse error: Invalid JSON"),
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
    // Read once per HTTP request; each message resolves it on its own (only if it needs a project).
    let binding = tools_graph::Binding::from_request(path, headers);
    let mut responses = Vec::new();
    for m in messages {
        if let Message::Request { id, method, params } = m {
            responses.push(reply(st, &principal, &binding, id, &method, &params).await);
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

pub type RpcResult = Result<Value, (i64, String)>;

/// The JSON-RPC response to one request.
pub async fn reply(
    st: &Arc<AppState>,
    principal: &Principal,
    binding: &tools_graph::Binding,
    id: Value,
    method: &str,
    params: &Value,
) -> Value {
    match dispatch(st, principal, binding, method, params).await {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    }
}

/// One JSON-RPC message of a non-HTTP transport (`cboard mcp` without a server): the response, or
/// None for a notification or a client response.
pub async fn handle_message(
    st: &Arc<AppState>,
    principal: &Principal,
    binding: &tools_graph::Binding,
    message: &Value,
) -> Option<Value> {
    match classify(message) {
        Some(Message::Request { id, method, params }) => {
            Some(reply(st, principal, binding, id, &method, &params).await)
        }
        Some(Message::Silent) => None,
        None => Some(json!({
            "jsonrpc": "2.0", "id": null,
            "error": {"code": INVALID_REQUEST, "message": "Invalid Request"},
        })),
    }
}

/// The `initialize` result: the newest protocol version both sides speak, plus the instructions.
pub fn initialize_result(params: &Value) -> RpcResult {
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
        "capabilities": {"tools": {"listChanged": true}, "prompts": {"listChanged": true}, "resources": {"listChanged": false}},
        "serverInfo": {"name": "cboard", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS_TEXT,
    }))
}

pub async fn dispatch(
    st: &Arc<AppState>,
    principal: &Principal,
    binding: &tools_graph::Binding,
    method: &str,
    params: &Value,
) -> RpcResult {
    match method {
        "initialize" => initialize_result(params),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools_graph::definitions()})),
        "tools/call" => {
            let name = params["name"].as_str().ok_or((
                INVALID_PARAMS,
                "Invalid params: name must be a string".to_owned(),
            ))?;
            let def = tools_graph::find(name)
                .ok_or_else(|| (INVALID_PARAMS, format!("Tool {name} not found")))?;
            Ok(tools_graph::call(st, principal.clone(), binding, def, &params["arguments"]).await)
        }
        "prompts/list" => Ok(json!({"prompts": prompts::list()})),
        "resources/list" => Ok(super::tools_scene::resource_list()),
        "resources/read" => {
            let uri = params["uri"].as_str().ok_or((
                INVALID_PARAMS,
                "Invalid params: uri must be a string".to_owned(),
            ))?;
            let resolved = match tools_graph::resolve_project(st, binding).await {
                Ok(project) => {
                    super::tools_scene::read_resource(st, principal.clone(), project, uri).await
                }
                Err(f) => Err(f),
            };
            resolved.map_err(|f| (INVALID_PARAMS, format!("{}: {}", f.code, f.message)))
        }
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
        assert!(route("/mcp"));
        // A project-bound path, in either case.
        assert!(route(&format!("/mcp/p/{id}")));
        assert!(route(&format!("/mcp/p/{}", id.to_ascii_lowercase())));
        for p in [
            "/mcp/".to_owned(),
            "/mcp/p/".to_owned(),
            "/mcp/p/nope".to_owned(),
            "/mcpx".to_owned(),
            "/mcp/p/019a4000-0000-7000-8000-0000000000aa/".to_owned(),
            "/mcp/p/019a4000000070008000000000000aa".to_owned(),
            "/mcp/p/019a4000-0000-7000-8000-0000000000zz".to_owned(),
            format!("/mcp/p/{id}/extra"),
            format!("/mcp/x/{id}"),
        ] {
            assert!(!route(&p), "{p}");
        }
    }

    #[test]
    fn a_project_path_binds_the_request_and_may_not_contradict_the_header() {
        use axum::http::HeaderValue;
        let a = "019a4000-0000-7000-8000-0000000000aa";
        let b = "019a4000-0000-7000-8000-0000000000bb";
        let mut headers = HeaderMap::new();
        let path = format!("/mcp/p/{}", a.to_ascii_uppercase());
        assert!(matches!(
            tools_graph::Binding::from_request(&path, &headers),
            tools_graph::Binding::Project(p) if p == a
        ));
        assert!(matches!(
            tools_graph::Binding::from_request("/mcp", &headers),
            tools_graph::Binding::Open
        ));
        headers.insert("x-cboard-project", HeaderValue::from_str(a).unwrap());
        assert!(matches!(
            tools_graph::Binding::from_request(&path, &headers),
            tools_graph::Binding::Project(p) if p == a
        ));
        headers.insert("x-cboard-project", HeaderValue::from_str(b).unwrap());
        assert!(matches!(
            tools_graph::Binding::from_request(&path, &headers),
            tools_graph::Binding::Bad
        ));
        assert!(matches!(
            tools_graph::Binding::from_request("/mcp/p/nope", &HeaderMap::new()),
            tools_graph::Binding::Bad
        ));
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
