//! Shared test support: a recording axum mock bound to 127.0.0.1:0 and MCP reply helpers.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::Request;
use axum::response::Response;
use axum::Router;
use base64::Engine;
use serde_json::{json, Value};

use cboard_context::api::{ContextApi, ContextApiOptions, Token};
use cboard_context::model::{Location, NodeInput};

pub const PROJECT: &str = "019a4000-0000-7000-8000-000000000011";
pub const TOKEN: &str = "cbp_super_secret_token_value";
/// The session cookie the mock hands to local-mode clients.
pub const LOCAL_COOKIE: &str = "cboard_session=local-test";
pub const LOCAL_COOKIE_HEADER: &str = "cboard_session=local-test; Path=/; HttpOnly";

#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    /// Path and query.
    pub uri: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Req {
    pub fn path(&self) -> &str {
        self.uri.split('?').next().unwrap_or("")
    }
    pub fn query(&self) -> HashMap<String, String> {
        let q = self.uri.split_once('?').map_or("", |(_, q)| q);
        form_urlencoded::parse(q.as_bytes()).into_owned().collect()
    }
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
    /// The MCP tool name of a tools/call request.
    pub fn tool(&self) -> Option<String> {
        self.json()
            .pointer("/params/name")
            .and_then(Value::as_str)
            .map(String::from)
    }
    /// The decoded `contribution_b64` of a submit_contribution call.
    pub fn contribution(&self) -> Value {
        let b64 = self
            .json()
            .pointer("/params/arguments/contribution_b64")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub delay: Duration,
}

impl Resp {
    pub fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.to_string(),
            delay: Duration::ZERO,
        }
    }
    pub fn status(status: u16) -> Self {
        Self {
            status,
            headers: vec![],
            body: "<html>Blocked</html>".into(),
            delay: Duration::ZERO,
        }
    }
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

fn mcp_result(result: Value) -> Resp {
    Resp::json(200, json!({"jsonrpc": "2.0", "id": 1, "result": result}))
}
fn text(payload: Value) -> Value {
    json!([{"type": "text", "text": payload.to_string()}])
}
/// A successful tool call: `{data}`.
pub fn mcp_data(data: Value) -> Resp {
    mcp_result(json!({"content": text(json!({"untrusted": true, "data": data}))}))
}
pub fn mcp_tool_error(code: &str) -> Resp {
    mcp_result(json!({"isError": true, "content": text(json!({"code": code, "message": "no"}))}))
}
pub fn applied(contribution: &Value) -> Resp {
    let ids: Vec<String> = contribution["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| format!("new-{}", n["clientKey"].as_str().unwrap()))
        .collect();
    mcp_data(
        json!({"status": "applied", "conflicts": [], "nodeIds": ids, "edgeIds": [], "graphRevision": 2}),
    )
}

pub struct Mock {
    pub url: String,
    pub requests: Arc<Mutex<Vec<Req>>>,
}

impl Mock {
    pub fn seen(&self) -> Vec<Req> {
        self.requests.lock().unwrap().clone()
    }
    pub fn tool_calls(&self, name: &str) -> Vec<Req> {
        self.seen()
            .into_iter()
            .filter(|r| r.tool().as_deref() == Some(name))
            .collect()
    }
}

/// A mock that also plays the local server's session and whoami (see `serve_raw` for neither).
pub async fn serve(handler: impl Fn(&Req) -> Resp + Send + Sync + 'static) -> Mock {
    serve_raw(move |req| {
        // A loopback URL is a local server to `cboard sync`: it starts a session for reads and
        // checks the open project with whoami before each write. Answer both here.
        if req.path() == "/v1/session" {
            Resp::json(200, json!({})).header("set-cookie", LOCAL_COOKIE_HEADER)
        } else if req.tool().as_deref() == Some("whoami") {
            mcp_data(json!({"project": {"id": PROJECT, "title": "p"}}))
        } else {
            handler(req)
        }
    })
    .await
}

/// A mock that answers every request with `handler`.
pub async fn serve_raw(handler: impl Fn(&Req) -> Resp + Send + Sync + 'static) -> Mock {
    let handler = Arc::new(handler);
    let requests: Arc<Mutex<Vec<Req>>> = Arc::default();
    let log = requests.clone();
    let app = Router::new().fallback(move |request: Request| {
        let (handler, log) = (handler.clone(), log.clone());
        async move {
            let (parts, body) = request.into_parts();
            let bytes = to_bytes(body, usize::MAX).await.unwrap();
            let req = Req {
                method: parts.method.to_string(),
                uri: parts.uri.to_string(),
                headers: parts
                    .headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                    .collect(),
                body: String::from_utf8_lossy(&bytes).into_owned(),
            };
            let resp = handler(&req);
            log.lock().unwrap().push(req);
            if !resp.delay.is_zero() {
                tokio::time::sleep(resp.delay).await;
            }
            let mut builder = Response::builder().status(resp.status);
            for (k, v) in resp.headers {
                builder = builder.header(k, v);
            }
            builder.body(Body::from(resp.body)).unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Mock { url, requests }
}

pub fn api(mock: &Mock) -> ContextApi {
    api_with(mock, ContextApiOptions::default())
}

pub fn api_with(mock: &Mock, options: ContextApiOptions) -> ContextApi {
    ContextApi::new(&mock.url, PROJECT, Token::new(TOKEN), options).unwrap()
}

pub fn location() -> Location {
    Location {
        kind: "repo".into(),
        repo: "fixture".into(),
        commit: "a".repeat(40),
        path: "packages/a.ts".into(),
        start_line: 1,
        end_line: 2,
    }
}

pub fn node(key: &str) -> NodeInput {
    NodeInput {
        reference: None,
        client_key: key.into(),
        namespace: "fixture".into(),
        node_type: "symbol".into(),
        title: key.into(),
        body: String::new(),
        status: None,
        properties: Default::default(),
        provenance: vec![location()],
        derivation: "extracted".into(),
    }
}
