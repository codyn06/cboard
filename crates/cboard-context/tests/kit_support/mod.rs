//! Shared helpers for the kit tests: a local axum mock (127.0.0.1:0) and fixture repositories.
#![allow(dead_code)]

pub mod connect;

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::Router;
use serde_json::{json, Value};
use tempfile::TempDir;

pub const PROJECT: &str = "11111111-2222-7333-8444-555555555555";

#[derive(Debug, Clone)]
pub struct Req {
    pub path: String,
    pub auth: String,
    /// The `X-Cboard-Project` header ("" when absent).
    pub project: String,
    pub body: Value,
}

pub struct Resp {
    pub status: u16,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

impl Resp {
    pub fn status(status: u16) -> Self {
        Self {
            status,
            body: "{}".into(),
            headers: vec![("content-type".into(), "application/json".into())],
        }
    }
    pub fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body: body.to_string(),
            headers: vec![("content-type".into(), "application/json".into())],
        }
    }
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

/// An MCP answer carrying `payload` as the tool's text content.
pub fn mcp_ok(payload: &Value) -> Resp {
    Resp::json(
        200,
        json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": payload.to_string()}]}}),
    )
}

pub fn mcp_tool_error() -> Resp {
    Resp::json(
        200,
        json!({"result": {"isError": true, "content": [{"type": "text", "text": "unknown tool"}]}}),
    )
}

type Handler = dyn Fn(&Req) -> Resp + Send + Sync;

pub struct Mock {
    pub url: String,
    pub port: u16,
    log: Arc<Mutex<Vec<Req>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct AppState {
    handler: Arc<Handler>,
    log: Arc<Mutex<Vec<Req>>>,
}

async fn serve(State(state): State<AppState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_default();
    let req = Req {
        path: parts.uri.path().to_string(),
        auth: parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string(),
        project: parts
            .headers
            .get("x-cboard-project")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string(),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    };
    state.log.lock().unwrap().push(req.clone());
    let resp = (state.handler)(&req);
    let mut builder = Response::builder().status(resp.status);
    for (name, value) in &resp.headers {
        builder = builder.header(name, value);
    }
    builder.body(Body::from(resp.body)).unwrap()
}

impl Mock {
    pub async fn start(handler: impl Fn(&Req) -> Resp + Send + Sync + 'static) -> Mock {
        let log = Arc::new(Mutex::new(Vec::new()));
        let state = AppState {
            handler: Arc::new(handler),
            log: log.clone(),
        };
        let app = Router::new().fallback(serve).with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Mock {
            url: format!("http://127.0.0.1:{port}"),
            port,
            log,
            task,
        }
    }

    /// An MCP server answering each tool with the payload in `tools` (an unknown tool is a tool error).
    pub async fn mcp(tools: Value, status: u16) -> Mock {
        Mock::start(move |req| {
            if req.path == "/healthz" {
                return Resp::status(200);
            }
            if status != 200 {
                return Resp::status(status);
            }
            match tool_name(req).and_then(|n| tools.get(&n)) {
                Some(payload) => mcp_ok(payload),
                None => mcp_tool_error(),
            }
        })
        .await
    }

    pub fn requests(&self) -> Vec<Req> {
        self.log.lock().unwrap().clone()
    }

    /// Names of the MCP tools called, in order.
    pub fn calls(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter(|r| r.path == "/mcp")
            .filter_map(tool_name)
            .collect()
    }
}

pub fn tool_name(req: &Req) -> Option<String> {
    req.body["params"]["name"].as_str().map(String::from)
}

/// An environment lookup over fixed pairs.
pub fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + Sync {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |name| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }
}

/// A temporary repository (an empty `.git` marks one) with an optional `.cboard.json`.
pub fn repo(config: Option<Value>) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("cboard-kit-")
        .tempdir()
        .unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    if let Some(config) = config {
        write(dir.path(), ".cboard.json", &config.to_string());
    }
    dir
}

/// A folder without `.git`: research-only.
pub fn folder(config: Option<Value>) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("cboard-kit-")
        .tempdir()
        .unwrap();
    if let Some(config) = config {
        write(dir.path(), ".cboard.json", &config.to_string());
    }
    dir
}

pub fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A port that refuses connections until this test process exits: bound, never listening, so no
/// other process can take it.
pub fn closed_port() -> u16 {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    std::mem::forget(socket);
    port
}
