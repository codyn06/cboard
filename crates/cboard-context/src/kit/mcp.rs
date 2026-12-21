//! Minimal client for a cboard `/mcp` endpoint, shared by the kit commands.
//! Port of `scripts/cboard-kit/mcp.js`. Never logs the token or response content.

use std::future::Future;
use std::time::Duration;

use serde_json::{json, Value};

use super::util::js_str;
use super::wait::Transient;
use crate::api::Token;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_TIMEOUT_MS: u64 = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpErrorKind {
    /// No answer: connection refused, DNS failure or timeout.
    Unreachable,
    /// HTTP 401 or 403.
    Unauthorized,
    /// The server answered with an error: 5xx, a JSON-RPC error or a tool error.
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpError {
    pub kind: McpErrorKind,
    pub message: String,
    /// Network failure, timeout or 5xx: worth retrying (cold start).
    pub transient: bool,
    /// The tool's own error code (`NO_ACTIVE_PROJECT`, `INTERNAL`, ...). None for transport, HTTP and
    /// numeric JSON-RPC errors.
    pub code: Option<String>,
}

impl McpError {
    pub fn new(kind: McpErrorKind, message: impl Into<String>, transient: bool) -> Self {
        Self {
            kind,
            message: message.into(),
            transient,
            code: None,
        }
    }
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpError {}

impl Transient for McpError {
    fn is_transient(&self) -> bool {
        self.transient
    }
}

/// An HTTP client that never follows a redirect (Authorization must not travel) and ignores
/// environment proxies, like Node's fetch.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .no_proxy()
        .build()
        .unwrap_or_default()
}

/// Calls one MCP tool and returns its parsed JSON payload (the tool's text content).
pub async fn mcp_call(
    api: &str,
    token: &Token,
    name: &str,
    args: Value,
    timeout_ms: u64,
) -> Result<Value, McpError> {
    if token.expose().is_empty() {
        return Err(McpError::new(McpErrorKind::Unauthorized, "no PAT", false));
    }
    let mut auth = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token.expose()))
        .map_err(|_| {
            McpError::new(
                McpErrorKind::Error,
                format!("{name}: the token is not a valid header value"),
                false,
            )
        })?;
    auth.set_sensitive(true);
    call(api, Some(auth), None, name, args, timeout_ms).await
}

/// True when a local server answers `/healthz` within `timeout`.
pub async fn local_healthy(api: &str, timeout: Duration) -> bool {
    http_client()
        .get(format!("{api}/healthz"))
        .timeout(timeout)
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

/// POSTs one JSON-RPC message (or a batch) to `{api}/mcp` and returns the JSON-RPC answer as the
/// server sent it, None when it answered with nothing (a notification: 202). `token` makes it a
/// hosted call (Bearer), `project` a local one bound by `X-Cboard-Project`. Nothing is logged: the
/// message and the token may hold private text.
pub async fn post_rpc(
    api: &str,
    token: Option<&Token>,
    project: Option<&str>,
    body: &Value,
    timeout: Duration,
) -> Result<Option<Value>, McpError> {
    let mut request = http_client()
        .post(format!("{api}/mcp"))
        .timeout(timeout)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(body);
    if let Some(token) = token {
        let mut auth =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(
                |_| {
                    McpError::new(
                        McpErrorKind::Error,
                        "the token is not a valid header value",
                        false,
                    )
                },
            )?;
        auth.set_sensitive(true);
        request = request.header(reqwest::header::AUTHORIZATION, auth);
    }
    if let Some(project) = project {
        request = request.header(PROJECT_HEADER, project.to_ascii_lowercase());
    }
    let res = request.send().await.map_err(|e| {
        let what = if e.is_timeout() {
            "timed out"
        } else {
            "request failed"
        };
        McpError::new(
            McpErrorKind::Unreachable,
            format!("{api}/mcp: {what}"),
            true,
        )
    })?;
    let status = res.status().as_u16();
    if status == 401 || status == 403 {
        return Err(McpError::new(
            McpErrorKind::Unauthorized,
            format!("{api}/mcp: {status}"),
            false,
        ));
    }
    let bytes = res.bytes().await.map_err(|_| {
        McpError::new(
            McpErrorKind::Unreachable,
            format!("{api}/mcp: connection lost"),
            true,
        )
    })?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return if status < 300 {
            Ok(None)
        } else {
            Err(McpError::new(
                McpErrorKind::Error,
                format!("{api}/mcp: {status}"),
                status >= 500,
            ))
        };
    }
    let not_json = || {
        McpError::new(
            McpErrorKind::Error,
            format!("{api}/mcp: response is not JSON ({status})"),
            status >= 500,
        )
    };
    let text = String::from_utf8_lossy(&bytes);
    // A server may answer as one SSE event; its data lines are the JSON.
    let json_text =
        if text.trim_start().starts_with("event:") || text.trim_start().starts_with("data:") {
            text.lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(str::trim_start)
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            text.into_owned()
        };
    serde_json::from_str(&json_text)
        .map(Some)
        .map_err(|_| not_json())
}

/// Header that binds a local MCP request to one project, whatever the cboard window has open.
pub const PROJECT_HEADER: &str = "X-Cboard-Project";

/// Calls one tool of a local (tokenless) server: no Authorization header is sent. `project` binds
/// the call to that project (`X-Cboard-Project`); None uses the project open in the window.
pub async fn mcp_call_local(
    api: &str,
    project: Option<&str>,
    name: &str,
    args: Value,
    timeout_ms: u64,
) -> Result<Value, McpError> {
    call(api, None, project, name, args, timeout_ms).await
}

async fn call(
    api: &str,
    auth: Option<reqwest::header::HeaderValue>,
    project: Option<&str>,
    name: &str,
    args: Value,
    timeout_ms: u64,
) -> Result<Value, McpError> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    });
    let mut request = http_client()
        .post(format!("{api}/mcp"))
        .timeout(Duration::from_millis(timeout_ms))
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(&body);
    if let Some(auth) = auth {
        request = request.header(reqwest::header::AUTHORIZATION, auth);
    }
    if let Some(project) = project {
        request = request.header(PROJECT_HEADER, project.to_ascii_lowercase());
    }
    let res = request.send().await.map_err(|_| {
        McpError::new(
            McpErrorKind::Unreachable,
            format!("{name}: request failed"),
            true,
        )
    })?;
    let status = res.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(McpError::new(
            McpErrorKind::Unauthorized,
            format!("{name}: {}", status.as_u16()),
            false,
        ));
    }
    if status.as_u16() >= 500 {
        return Err(McpError::new(
            McpErrorKind::Error,
            format!("{name}: {}", status.as_u16()),
            true,
        ));
    }
    let not_json = || {
        McpError::new(
            McpErrorKind::Error,
            format!("{name}: response is not JSON"),
            false,
        )
    };
    let bytes = res.bytes().await.map_err(|_| not_json())?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| not_json())?;
    // A JSON-RPC error (numeric code, for example -32602): no tool code, never a rollback.
    if let Some(error) = body.get("error").filter(|e| e.is_object()) {
        let code = error.get("code").map(Value::to_string).unwrap_or_default();
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("error");
        return Err(McpError::new(
            McpErrorKind::Error,
            format!("{name}: JSON-RPC {code}: {message}"),
            false,
        ));
    }
    let result = body.get("result").filter(|r| r.is_object());
    let text = result
        .and_then(|r| r.get("content"))
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("text"))
        .and_then(Value::as_str);
    let tool_error = || McpError::new(McpErrorKind::Error, format!("{name}: tool error"), false);
    let (Some(result), Some(text)) = (result, text) else {
        return Err(tool_error());
    };
    if !status.is_success() || result.get("isError").is_some_and(truthy) {
        // A tool failure carries {code, message} as its text.
        let failure: Option<Value> = serde_json::from_str(text).ok();
        let code = failure
            .as_ref()
            .and_then(|f| f.get("code"))
            .and_then(Value::as_str)
            .map(String::from);
        let mut error = tool_error();
        if let Some(code) = &code {
            error.message = format!("{name}: {code}");
        }
        error.code = code;
        return Err(error);
    }
    serde_json::from_str(text).map_err(|_| {
        McpError::new(
            McpErrorKind::Error,
            format!("{name}: tool output is not JSON"),
            false,
        )
    })
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Logs in again when the token is missing, expired or revoked.
pub const LOGIN_COMMAND: &str = "cboard connect";
/// Replaces a token that still works (connect alone keeps it).
pub const RENEW_COMMAND: &str = "cboard connect --renew";
const NEAR_EXPIRY_DAYS: f64 = 14.0;

/// The token's own view of itself (`whoami`).
#[derive(Debug, Clone, PartialEq)]
pub struct Whoami {
    pub read_only: bool,
    pub scopes: Vec<Value>,
    pub days_remaining: Option<f64>,
    pub expires_at: Option<String>,
}

impl Whoami {
    /// None when the value is not a whoami payload (an older server answers differently).
    pub fn from_value(raw: &Value) -> Option<Self> {
        let me = raw.get("data").filter(|d| !d.is_null()).unwrap_or(raw);
        let scopes = me.get("scopes")?.as_array()?.clone();
        let read_only = me.get("readOnly")?.as_bool()?;
        Some(Self {
            read_only,
            scopes,
            days_remaining: me
                .get("daysRemaining")
                .and_then(Value::as_f64)
                .filter(|d| d.is_finite()),
            expires_at: me
                .get("expiresAt")
                .and_then(Value::as_str)
                .map(String::from),
        })
    }
}

/// The token's own view of itself; None on an older server, a network error or junk.
pub async fn fetch_whoami<F>(call: F) -> Option<Whoami>
where
    F: Future<Output = Result<Value, McpError>>,
{
    Whoami::from_value(&call.await.ok()?)
}

/// Short facts about a whoami result: scopes, expiry date, read-only flag, expiry warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhoamiInfo {
    pub read_only: bool,
    pub scopes: String,
    pub expires: String,
    pub warning: String,
}

pub fn describe_whoami(me: &Whoami) -> WhoamiInfo {
    let date: String = me
        .expires_at
        .as_deref()
        .map(|d| d.chars().take(10).collect())
        .unwrap_or_default();
    let days = me.days_remaining;
    WhoamiInfo {
        read_only: me.read_only,
        scopes: me
            .scopes
            .iter()
            .map(|s| match s {
                Value::Null => String::new(),
                other => js_str(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(", "),
        expires: if date.is_empty() {
            String::new()
        } else {
            match days {
                Some(d) => format!("{date}, {} days left", super::util::js_number_text(d)),
                None => date,
            }
        },
        warning: match days {
            Some(d) if d <= NEAR_EXPIRY_DAYS => format!(
                "token expires in {} day(s); renew: {RENEW_COMMAND}",
                super::util::js_number_text(d)
            ),
            _ => String::new(),
        },
    }
}
