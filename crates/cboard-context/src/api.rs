//! Graph HTTP/MCP client, batching and snapshot reconciliation.
//! Port of `packages/code-context/src/api.ts` plus the state-file step of `cli.ts sync()`.
//!
//! Digest note: `digest` is the SHA-256 of the snapshot's JSON. Struct fields serialize in the
//! declaration order of `model.rs`; free-form maps (`properties`) are `serde_json::Map`s, which are
//! key-sorted unless the workspace enables serde_json's `preserve_order`. A digest therefore equals the
//! JS one only for snapshots whose property keys are already alphabetical; it is always stable
//! between Rust runs, which is all the state file relies on.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::cache::{read_heads, Fetched, HeadRead, HeadStore, OrderedMap, RejectsSince};
use crate::model::{
    Contribution, EdgeInput, EdgeRevision, Location, NodeInput, QueryResult, Receipt, RemoteEdge,
    RemoteNode, Revision, Snapshot,
};
use crate::wake::{retry_wake, Transient, WakeOptions, WAKE_BUDGET_MS};

const LOCAL_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];
/// One reconcile run gives up after this long (the JS had no overall bound).
pub const RECONCILE_DEADLINE: Duration = Duration::from_secs(10 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_ATTEMPT_MS: u64 = 30_000;

/// A bearer token. Never printed: `Debug` is redacted and there is no `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// `GraphHttpError`: a non-2xx answer (a redirect is one too: it is never followed).
    Http(u16),
    /// `GraphToolError`: the MCP tool answered `isError`.
    Tool {
        tool: String,
        code: String,
    },
    /// No usable answer: connection failure or timeout (the JS TypeError / TimeoutError).
    Transport(String),
    Msg(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(status) => write!(f, "Graph HTTP {status}"),
            Self::Tool { tool, code } => write!(f, "Graph MCP {tool}: {code}"),
            Self::Transport(message) => write!(f, "Graph request failed: {message}"),
            Self::Msg(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    fn msg(text: impl Into<String>) -> Self {
        Self::Msg(text.into())
    }
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http(status) => Some(*status),
            _ => None,
        }
    }
}

impl Transient for ApiError {
    fn is_transient(&self) -> bool {
        match self {
            Self::Http(status) => *status >= 500,
            Self::Transport(_) => true,
            _ => false,
        }
    }
}

impl RejectsSince for ApiError {
    fn rejects_since(&self) -> bool {
        self.status() == Some(400)
    }
}

/// One message for a loopback URL that asks for authentication: the local server is tokenless, so
/// this is probably a tunnel or proxy to a hosted server, which logging in locally cannot fix.
pub const LOCAL_AUTH_REQUIRED: &str = "this local URL requires authentication; it may forward to a hosted server. Set server to the https URL";

const TRUNCATED_SUFFIX: &str = ": response truncated";

fn is_truncated(error: &ApiError) -> bool {
    matches!(error, ApiError::Msg(m) if m.starts_with("Graph MCP ") && m.ends_with(TRUNCATED_SUFFIX))
}

fn transport(error: reqwest::Error) -> ApiError {
    ApiError::Transport(error.without_url().to_string())
}

#[derive(Clone, Default)]
pub struct ContextApiOptions {
    /// Mirror of the heads read at the previous sync; reconcile then fetches only what changed.
    pub heads: Option<Arc<dyn HeadStore>>,
    pub wake: WakeOptions,
    /// Overall bound for one reconcile run; `None` is `RECONCILE_DEADLINE`.
    pub deadline: Option<Duration>,
    /// Talk to a local server: tokenless MCP writes and session-cookie reads. Set from
    /// `Resolved::local` (`config::is_local_host`), never guessed here.
    pub local: bool,
}

pub struct ContextApi {
    client: reqwest::Client,
    /// Server root without a trailing slash.
    root: String,
    /// A local server (desktop app or `cboard serve`): tokenless MCP writes, session-cookie reads.
    local: bool,
    /// The local session cookie (`name=value`), minted on first use.
    cookie: std::sync::Mutex<Option<String>>,
    base: String,
    mcp: String,
    wake: WakeOptions,
    heads: Option<Arc<dyn HeadStore>>,
    server: String,
    project: String,
    token: Token,
    deadline: Duration,
}

impl std::fmt::Debug for ContextApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextApi")
            .field("server", &self.server)
            .field("project", &self.project)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl ContextApi {
    pub fn new(
        server: &str,
        project: &str,
        token: Token,
        options: ContextApiOptions,
    ) -> Result<Self, ApiError> {
        let url = reqwest::Url::parse(server).map_err(|_| ApiError::msg("Invalid server URL"))?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some_and(|q| !q.is_empty())
            || url.fragment().is_some_and(|f| !f.is_empty())
            || !["http", "https"].contains(&url.scheme())
        {
            return Err(ApiError::msg("Invalid server URL"));
        }
        let host = url.host_str().unwrap_or("");
        if url.scheme() == "http" && !LOCAL_HOSTS.contains(&host) {
            return Err(ApiError::msg("Remote servers require HTTPS"));
        }
        if !is_uuid(project) {
            return Err(ApiError::msg("Project must be a UUID"));
        }
        let root = server.strip_suffix('/').unwrap_or(server);
        // A sleeping hosted service needs a minute or so to wake; a local graph is up or it is not.
        let mut wake = options.wake;
        wake.budget_ms
            .get_or_insert(if LOCAL_HOSTS.contains(&host) {
                0
            } else {
                WAKE_BUDGET_MS
            });
        // Authorization must never follow a redirect: no redirects, no env proxies (as Node's fetch).
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .no_proxy()
            .build()
            .map_err(transport)?;
        Ok(Self {
            client,
            root: root.to_string(),
            local: options.local,
            cookie: std::sync::Mutex::new(None),
            base: format!("{root}/v1/graph/projects/{project}"),
            mcp: format!("{root}/mcp"),
            wake,
            heads: options.heads,
            server: server.to_string(),
            project: project.to_string(),
            token,
            deadline: options.deadline.unwrap_or(RECONCILE_DEADLINE),
        })
    }

    fn bearer(&self) -> Result<reqwest::header::HeaderValue, ApiError> {
        let mut value =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", self.token.expose()))
                .map_err(|_| {
                    ApiError::msg("The token contains characters not allowed in a header")
                })?;
        value.set_sensitive(true);
        Ok(value)
    }

    /// Retries a request while the hosted service wakes. shortcut: a local server (budget 0) would get
    /// the JS 1 s clamp as its timeout; it uses the plain per-attempt timeout instead.
    async fn waking<T, F, Fut>(&self, mut attempt: F) -> Result<T, ApiError>
    where
        F: FnMut(Duration) -> Fut,
        Fut: Future<Output = Result<T, ApiError>>,
    {
        let attempt_ms = self.wake.attempt_ms.unwrap_or(DEFAULT_ATTEMPT_MS);
        let local = self.wake.budget_ms == Some(0);
        retry_wake(
            |ms| attempt(Duration::from_millis(if local { attempt_ms } else { ms })),
            &self.wake,
        )
        .await
    }

    /// The local session cookie: any cookie-less GET under /v1 starts a session, and graph REST
    /// reads accept it as the local user. `fresh` mints a new one (after a 401).
    async fn session_cookie(&self, fresh: bool) -> Result<String, ApiError> {
        if !fresh {
            if let Some(cookie) = self.cookie.lock().ok().and_then(|c| c.clone()) {
                return Ok(cookie);
            }
        }
        let url = format!("{}/v1/session", self.root);
        let response = self
            .waking(|timeout| {
                let request = self.client.get(&url).timeout(timeout);
                async move { request.send().await.map_err(transport) }
            })
            .await?;
        let cookie = response
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::trim)
            .filter(|c| c.contains('='))
            .map(String::from)
            .ok_or_else(|| ApiError::msg(LOCAL_AUTH_REQUIRED))?;
        if let Ok(mut slot) = self.cookie.lock() {
            *slot = Some(cookie.clone());
        }
        Ok(cookie)
    }

    /// A local REST read with the session cookie; on a 401 the cookie is minted again once.
    async fn local_get(&self, url: &str) -> Result<Vec<u8>, ApiError> {
        for fresh in [false, true] {
            let cookie = self.session_cookie(fresh).await?;
            let read = self
                .waking(|timeout| {
                    let request = self
                        .client
                        .get(url)
                        .timeout(timeout)
                        .header(reqwest::header::COOKIE, cookie.clone());
                    async move {
                        let response = request.send().await.map_err(transport)?;
                        if !response.status().is_success() {
                            return Err(ApiError::Http(response.status().as_u16()));
                        }
                        response.bytes().await.map_err(transport)
                    }
                })
                .await;
            match read {
                Err(ApiError::Http(401)) => continue,
                other => return other.map(|b| b.to_vec()),
            }
        }
        Err(ApiError::msg(LOCAL_AUTH_REQUIRED))
    }

    async fn request<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        let url = format!("{}{}", self.base, path);
        if self.local {
            let bytes = self.local_get(&url).await?;
            return serde_json::from_slice(&bytes)
                .map_err(|_| ApiError::msg("Graph response is not valid JSON"));
        }
        let bytes = self
            .waking(|timeout| {
                let request = self.client.get(&url).timeout(timeout);
                async move {
                    let response = request
                        .header(reqwest::header::AUTHORIZATION, self.bearer()?)
                        .send()
                        .await
                        .map_err(transport)?;
                    if !response.status().is_success() {
                        return Err(ApiError::Http(response.status().as_u16()));
                    }
                    response.bytes().await.map_err(transport)
                }
            })
            .await?;
        serde_json::from_slice(&bytes)
            .map_err(|_| ApiError::msg("Graph response is not valid JSON"))
    }

    /// Writes go through the MCP submit_contribution tool: the CDN firewall in front of the hosted
    /// service blocks code-sync payloads on the REST contribution route (Cloudflare 403 "Blocked").
    async fn call_tool(&self, name: &str, mut arguments: Value) -> Result<Value, ApiError> {
        // The local endpoint is scoped to its open project; its tool schemas have no project_id.
        if self.local {
            if let Some(args) = arguments.as_object_mut() {
                args.remove("project_id");
            }
        }
        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        }))
        .map_err(|e| ApiError::msg(e.to_string()))?;
        let response = self
            .waking(|timeout| {
                let request = self
                    .client
                    .post(&self.mcp)
                    .timeout(timeout)
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .body(body.clone());
                async move {
                    let request = if self.local {
                        // Bind every local call to this project, whatever the cboard window has open.
                        request.header(
                            crate::kit::mcp::PROJECT_HEADER,
                            self.project.to_ascii_lowercase(),
                        )
                    } else {
                        request.header(reqwest::header::AUTHORIZATION, self.bearer()?)
                    };
                    let response = request.send().await.map_err(transport)?;
                    let status = response.status().as_u16();
                    if self.local && (status == 401 || status == 403) {
                        return Err(ApiError::msg(LOCAL_AUTH_REQUIRED));
                    }
                    if !response.status().is_success() {
                        return Err(ApiError::Http(status));
                    }
                    Ok(response)
                }
            })
            .await?;
        let bytes = response.bytes().await.map_err(transport)?;
        let reply: Value = serde_json::from_slice(&bytes)
            .map_err(|_| ApiError::msg("Graph response is not valid JSON"))?;
        let text = reply
            .pointer("/result/content/0/text")
            .and_then(Value::as_str);
        let error = reply
            .get("error")
            .filter(|e| !e.is_null() && e.as_bool() != Some(false));
        let Some(text) = text.filter(|_| error.is_none()) else {
            let message = error
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("malformed response");
            return Err(ApiError::Msg(format!("Graph MCP {name}: {message}")));
        };
        let payload: Value = serde_json::from_str(text)
            .map_err(|_| ApiError::Msg(format!("Graph MCP {name}: malformed response")))?;
        if reply.pointer("/result/isError").and_then(Value::as_bool) == Some(true) {
            let code = payload
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("error");
            return Err(ApiError::Tool {
                tool: name.into(),
                code: code.into(),
            });
        }
        let truncated = payload.get("truncated").and_then(Value::as_bool) == Some(true);
        match payload.get("data") {
            Some(data) if !truncated => Ok(data.clone()),
            _ => Err(ApiError::Msg(format!("Graph MCP {name}{TRUNCATED_SUFFIX}"))),
        }
    }

    /// True when the server has recorded this contribution (it was applied or deliberately returned).
    pub async fn contribution_recorded(&self, id: &str) -> Result<bool, ApiError> {
        match self
            .call_tool(
                "get_contribution_status",
                json!({ "project_id": self.project, "contribution_id": id }),
            )
            .await
        {
            Ok(_) => Ok(true),
            // A cut-off status reply still proves the contribution exists.
            Err(error) if is_truncated(&error) => Ok(true),
            Err(ApiError::Tool { code, .. }) if code == "NOT_FOUND" => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub async fn query(&self, filters: &[(String, String)]) -> Result<QueryResult, ApiError> {
        self.request(&format!("/query?{}", encode(filters))).await
    }

    pub async fn all(&self, filters: &[(&str, &str)]) -> Result<QueryResult, ApiError> {
        let owned: Vec<(String, String)> = filters
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        self.all_owned(owned).await
    }

    async fn all_owned(&self, filters: Vec<(String, String)>) -> Result<QueryResult, ApiError> {
        let mut nodes = Vec::new();
        let mut edges: OrderedMap<RemoteEdge> = OrderedMap::default();
        let mut cursor: Option<String> = None;
        // Pages are separate snapshots: the oldest one is the revision the whole read is good for.
        let mut revision = i64::MAX;
        let mut seen = HashSet::new();
        loop {
            let mut query = set(filters.clone(), "limit", "300");
            if let Some(cursor) = &cursor {
                query = set(query, "cursor", cursor);
            }
            let page = self.query(&query).await?;
            nodes.extend(page.nodes);
            for edge in page.edges {
                edges.insert(edge.id.clone(), edge);
            }
            revision = revision.min(page.revision);
            cursor = page.next_cursor.filter(|c| !c.is_empty());
            if page.truncated && cursor.is_none() {
                return Err(ApiError::msg(
                    "Graph response truncated without continuation",
                ));
            }
            match &cursor {
                Some(c) if !seen.insert(c.clone()) => {
                    return Err(ApiError::msg("Repeated graph cursor"))
                }
                Some(_) => {}
                None => break,
            }
        }
        Ok(QueryResult {
            nodes,
            edges: edges.into_values().collect(),
            revision,
            truncated: false,
            next_cursor: None,
        })
    }

    /// Local calls are bound to `self.project` by header; this pre-check reports a server that is
    /// missing the project, or an older one that ignores the binding, before any write.
    /// A transient failure is tried once more (a local server has no wake budget to retry within).
    async fn guard_project(&self) -> Result<(), ApiError> {
        let me = match self.call_tool("whoami", json!({})).await {
            Err(error) if error.is_transient() => self.call_tool("whoami", json!({})).await,
            other => other,
        };
        let me = match me {
            Err(ApiError::Tool { code, .. }) if code == "NO_ACTIVE_PROJECT" => {
                return Err(ApiError::Msg(format!(
                    "the local server has no open project; open {} in cboard",
                    self.project
                )))
            }
            Err(ApiError::Tool { code, .. }) if code == "PROJECT_NOT_FOUND" => {
                return Err(ApiError::Msg(format!(
                    "project {} is not on the local server; open or create it in cboard, or pass --project <id>",
                    self.project
                )))
            }
            Err(ApiError::Tool { code, .. }) if code == "BAD_PROJECT" => {
                return Err(ApiError::Msg(format!(
                    "the local server refused project {} (X-Cboard-Project); check the project id",
                    self.project
                )))
            }
            other => other?,
        };
        let open = me
            .pointer("/project/id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if open.eq_ignore_ascii_case(&self.project) {
            return Ok(());
        }
        Err(ApiError::Msg(format!(
            "the local server answered for project {open}, not {}: it ignores the project binding; update the cboard app, or open {} in cboard",
            self.project, self.project
        )))
    }

    pub async fn submit(&self, body: &Contribution) -> Result<Receipt, ApiError> {
        if self.local {
            self.guard_project().await?;
        }
        let json = serde_json::to_vec(body).map_err(|e| ApiError::msg(e.to_string()))?;
        let sent = self
            .call_tool(
                "submit_contribution",
                // Encoded so the hosted CDN firewall cannot match source excerpts as attacks (#65).
                json!({
                    "project_id": self.project,
                    "contribution_b64": base64::engine::general_purpose::STANDARD.encode(json),
                }),
            )
            .await;
        let data = match sent {
            // A truncated receipt means the write committed but the answer was cut: never resubmit.
            // Read the stored receipt instead, or stop.
            Err(error) if self.local && is_truncated(&error) => {
                let id = &body.contribution_id;
                if !self.contribution_recorded(id).await? {
                    return Err(error);
                }
                self.call_tool("get_contribution_status", json!({ "contribution_id": id }))
                    .await
                    .map_err(|_| {
                        ApiError::Msg(format!(
                            "contribution {id} was applied but its receipt could not be read; run cboard sync again"
                        ))
                    })?
            }
            other => other?,
        };
        let receipt: Receipt = serde_json::from_value(data)
            .map_err(|_| ApiError::msg("Graph MCP submit_contribution: malformed response"))?;
        if receipt.status != "applied" {
            return Err(ApiError::Msg(format!(
                "Contribution returned; batch applied nothing: {}",
                serde_json::to_string(&receipt.conflicts).unwrap_or_default()
            )));
        }
        Ok(receipt)
    }

    pub async fn node_edges(&self, id: &str) -> Result<Vec<RemoteEdge>, ApiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            edges: Vec<RemoteEdge>,
            #[serde(default)]
            truncated: bool,
            next_edge_cursor: Option<String>,
        }
        let mut edges = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let suffix = cursor.as_ref().map_or(String::new(), |c| {
                format!(
                    "&edge_cursor={}",
                    form_urlencoded::byte_serialize(c.as_bytes()).collect::<String>()
                )
            });
            let page: Page = self
                .request(&format!("/nodes/{id}?include_inactive=true{suffix}"))
                .await?;
            edges.extend(page.edges);
            cursor = page.next_edge_cursor.filter(|c| !c.is_empty());
            if page.truncated && cursor.is_none() {
                return Err(ApiError::msg("Node edges truncated without continuation"));
            }
            if cursor.is_none() {
                return Ok(edges);
            }
        }
    }

    /// Edges of a namespace: active ones, or with `since` every head written after that revision.
    pub async fn all_edges(
        &self,
        namespace: &str,
        since: Option<i64>,
    ) -> Result<(Vec<RemoteEdge>, i64), ApiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            edges: Vec<RemoteEdge>,
            #[serde(default)]
            truncated: bool,
            next_cursor: Option<String>,
            revision: i64,
        }
        let mut edges = Vec::new();
        let mut cursor: Option<String> = None;
        let mut revision = i64::MAX;
        let mut seen = HashSet::new();
        loop {
            let mut query = vec![
                ("namespace".to_string(), namespace.to_string()),
                ("limit".into(), "300".into()),
            ];
            if let Some(since) = since {
                query.push(("include_inactive".into(), "true".into()));
                query.push(("since".into(), since.to_string()));
            }
            if let Some(cursor) = &cursor {
                query.push(("cursor".into(), cursor.clone()));
            }
            let page: Page = self.request(&format!("/edges?{}", encode(&query))).await?;
            edges.extend(page.edges);
            revision = revision.min(page.revision);
            cursor = page.next_cursor.filter(|c| !c.is_empty());
            if page.truncated && cursor.is_none() {
                return Err(ApiError::msg("Edge list truncated without continuation"));
            }
            match &cursor {
                Some(c) if !seen.insert(c.clone()) => {
                    return Err(ApiError::msg("Repeated edge cursor"))
                }
                Some(_) => {}
                None => return Ok((edges, revision)),
            }
        }
    }

    fn head_key(&self, kind: &str, namespace: &str) -> String {
        format!("{kind}|{}|{}|{namespace}", self.server, self.project)
    }

    /// Active nodes of a namespace, refreshed from the head cache by revision when there is one.
    pub async fn node_heads(&self, namespace: &str) -> Result<HeadRead<RemoteNode>, ApiError> {
        read_heads(
            self.heads.as_deref(),
            &self.head_key("nodes", namespace),
            |since| async move {
                let mut filters = vec![("namespace".to_string(), namespace.to_string())];
                if let Some(since) = since {
                    filters.push(("include_inactive".into(), "true".into()));
                    filters.push(("since".into(), since.to_string()));
                }
                let read = self.all_owned(filters).await?;
                Ok(Fetched {
                    rows: read.nodes,
                    revision: read.revision,
                })
            },
            false,
        )
        .await
    }

    /// Active edges of a namespace, refreshed from the head cache by revision when there is one.
    /// `fresh` reads them in full: a full read hides edges of inactive nodes, so once a node is
    /// revived its unchanged edges reappear without a newer revision for a delta to find.
    pub async fn edge_heads(
        &self,
        namespace: &str,
        fresh: bool,
    ) -> Result<Vec<RemoteEdge>, ApiError> {
        let read = read_heads(
            self.heads.as_deref(),
            &self.head_key("edges", namespace),
            |since| async move {
                let (rows, revision) = self.all_edges(namespace, since).await?;
                Ok(Fetched { rows, revision })
            },
            fresh,
        )
        .await?;
        Ok(read.rows)
    }
}

/// Form-urlencoded, like `URLSearchParams`.
fn encode(pairs: &[(String, String)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

/// `{...filters, key: value}`: an existing key keeps its position.
fn set(mut pairs: Vec<(String, String)>, key: &str, value: &str) -> Vec<(String, String)> {
    match pairs.iter_mut().find(|(k, _)| k == key) {
        Some(pair) => pair.1 = value.to_string(),
        None => pairs.push((key.to_string(), value.to_string())),
    }
    pairs
}

// Leave room for defaults filled by the server before it checks the 200,000-byte limit.
const BATCH_BYTES: usize = 180_000;
// Node writes run pairwise similarity checks (#43); relationship-only writes skip those checks.
pub const BATCH_ITEMS: usize = 50;
pub const EDGE_BATCH_ITEMS: usize = 200;

pub fn chunks<T: Clone>(
    items: &[T],
    make: impl Fn(&[T]) -> Contribution,
    max_items: usize,
) -> Result<Vec<Vec<T>>, ApiError> {
    let too_big = || ApiError::msg("Single contribution item exceeds 200KB");
    let size = |items: &[T]| serde_json::to_vec(&make(items)).map_or(usize::MAX, |b| b.len());
    let mut result = Vec::new();
    let mut current: Vec<T> = Vec::new();
    for item in items {
        let mut candidate = current.clone();
        candidate.push(item.clone());
        if candidate.len() > max_items || size(&candidate) > BATCH_BYTES {
            if current.is_empty() {
                return Err(too_big());
            }
            result.push(std::mem::take(&mut current));
            current = vec![item.clone()];
            if size(&current) > BATCH_BYTES {
                return Err(too_big());
            }
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        result.push(current);
    }
    Ok(result)
}

/// A failure that suggests the transaction did not commit. A PostgreSQL statement timeout reaches
/// the client through the MCP tool wrapper as HTTP 200 with isError and the code "INTERNAL"; HTTP 5xx
/// only comes from a gateway or proxy in front of the server.
/// Known race: after a 502/504 the server may still commit after get_contribution_status returned
/// NOT_FOUND; the halves then hit conflicts and the run stops. That is safe but not self-healing.
fn is_rolled_back(error: &ApiError) -> bool {
    match error {
        ApiError::Http(status) => *status >= 500,
        ApiError::Tool { code, .. } => code == "INTERNAL",
        _ => false,
    }
}

/// Submits one batch. On a server error or statement timeout the batch is retried once as two
/// halves, but only after the server confirms it never recorded the original contribution. A
/// failure of either half propagates and stops the run. Returns one receipt per submitted piece.
pub async fn submit_batch<T: Clone>(
    api: &ContextApi,
    group: &[T],
    make: impl Fn(&[T]) -> Contribution,
) -> Result<Vec<(Vec<T>, Receipt)>, ApiError> {
    let whole = make(group);
    match api.submit(&whole).await {
        Ok(receipt) => Ok(vec![(group.to_vec(), receipt)]),
        Err(error) => {
            if group.len() < 2 || !is_rolled_back(&error) {
                return Err(error);
            }
            if api.contribution_recorded(&whole.contribution_id).await? {
                return Err(error);
            }
            let mid = group.len().div_ceil(2);
            let mut out = Vec::new();
            for half in [&group[..mid], &group[mid..]] {
                out.push((half.to_vec(), api.submit(&make(half)).await?));
            }
            Ok(out)
        }
    }
}

/// Approximates ICU's root collation for `String.prototype.localeCompare`: punctuation before digits
/// before letters, letters case-insensitively first, lowercase before uppercase on a tie.
/// shortcut: non-ASCII letters sort by code point after ASCII letters; upgrade if such keys matter.
pub(crate) fn locale_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    const SYMBOLS: &str = " \t\n\r_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    fn primary(c: char) -> (u8, u32) {
        if let Some(i) = SYMBOLS.find(c) {
            (0, i as u32)
        } else if c.is_ascii_digit() {
            (1, c as u32)
        } else if c.is_ascii_alphabetic() {
            (2, c.to_ascii_lowercase() as u32)
        } else {
            (3, c as u32)
        }
    }
    let by_primary = a.chars().map(primary).cmp(b.chars().map(primary));
    by_primary
        .then_with(|| {
            // Tertiary level: at the first case difference, lowercase wins.
            a.chars().zip(b.chars()).find(|(x, y)| x != y).map_or(
                std::cmp::Ordering::Equal,
                |(x, _)| {
                    if x.is_lowercase() {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                },
            )
        })
        .then_with(|| a.cmp(b))
}

/// `JSON.stringify` of `value` with every object's keys sorted (the JS `stable()`).
pub(crate) fn stable(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            Value::Object(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_by(|a, b| locale_cmp(a.0, b.0));
                out.push('{');
                for (i, (key, item)) in entries.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push(':');
                    write(item, out);
                }
                out.push('}');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// A commit-only change is not a content change (#145); the repository node keeps it for the lag brief.
fn without_commit(locators: &[Location]) -> Value {
    Value::Array(
        locators
            .iter()
            .map(|l| {
                let mut v = to_value(l);
                if let Some(map) = v.as_object_mut() {
                    map.remove("commit");
                }
                v
            })
            .collect(),
    )
}

fn comparable(n: &NodeInput) -> String {
    stable(&json!([
        n.title,
        n.body,
        n.status,
        n.properties,
        n.derivation,
        if n.node_type == "repository" {
            to_value(&n.provenance)
        } else {
            without_commit(&n.provenance)
        },
    ]))
}

fn edge_key(
    edge_type: &str,
    from: &str,
    to: &str,
    properties: &serde_json::Map<String, Value>,
) -> String {
    stable(&json!([
        edge_type,
        from,
        to,
        properties
            .get("contextNamespace")
            .cloned()
            .unwrap_or(Value::Null),
        if edge_type == "amends" {
            properties.get("scope").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        },
    ]))
}

fn key_of(e: &EdgeInput) -> String {
    edge_key(&e.edge_type, &e.from, &e.to, &e.properties)
}

/// Up to this many absent keys get individual lookups; more use the project-wide types scan.
const KEY_LOOKUP_MAX: usize = 50;
const KEY_LOOKUP_CONCURRENCY: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reconciled {
    pub contributions: usize,
    pub digest: String,
}

fn hex_sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The head cache is a mirror refreshed from the server by revision, and the server stays
/// authoritative: a doubtful cache is dropped for a full read, never trusted.
/// `anchors`: nodes outside the snapshot (other namespaces) that edges may point to, by client key.
/// `adopted`: nodes outside the namespace (hand-written) the snapshot takes over, by client key;
/// revised in place, never superseded.
pub async fn reconcile(
    api: &ContextApi,
    snapshot: &Snapshot,
    namespace: &str,
    supersede: bool,
    anchors: &HashMap<String, String>,
    adopted: &HashMap<String, RemoteNode>,
) -> Result<Reconciled, ApiError> {
    let contributions =
        reconcile_contributions(api, snapshot, namespace, supersede, anchors, adopted).await?;
    let json = serde_json::to_string(snapshot).map_err(|e| ApiError::msg(e.to_string()))?;
    Ok(Reconciled {
        contributions,
        digest: hex_sha256(&json),
    })
}

fn describe(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 && secs.is_multiple_of(60) && d.subsec_nanos() == 0 {
        format!("{} minutes", secs / 60)
    } else {
        format!("{d:?}")
    }
}

/// `reconcile` without the digest, bounded by the client's overall deadline.
pub async fn reconcile_contributions(
    api: &ContextApi,
    snapshot: &Snapshot,
    namespace: &str,
    supersede: bool,
    anchors: &HashMap<String, String>,
    adopted: &HashMap<String, RemoteNode>,
) -> Result<usize, ApiError> {
    tokio::time::timeout(
        api.deadline,
        reconcile_run(api, snapshot, namespace, supersede, anchors, adopted),
    )
    .await
    .unwrap_or_else(|_| {
        Err(ApiError::Msg(format!(
            "Reconcile gave up: it did not finish within {}; run it again to continue",
            describe(api.deadline)
        )))
    })
}

fn empty() -> Contribution {
    Contribution {
        contribution_id: uuid::Uuid::new_v4().to_string(),
        summary: "Deterministic repository context sync".into(),
        ..Contribution::default()
    }
}

async fn reconcile_run(
    api: &ContextApi,
    snapshot: &Snapshot,
    namespace: &str,
    supersede: bool,
    anchors: &HashMap<String, String>,
    adopted: &HashMap<String, RemoteNode>,
) -> Result<usize, ApiError> {
    // Active heads only: history is not re-downloaded on every sync (#145).
    let heads = api.node_heads(namespace).await?;
    let (existing, steady) = (heads.rows, heads.steady);
    let mut by_key: HashMap<String, RemoteNode> = existing
        .iter()
        .map(|n| (n.node.client_key.clone(), n.clone()))
        .collect();
    for (key, n) in adopted {
        by_key.entry(key.clone()).or_insert_with(|| n.clone());
    }
    // Absent keys are new, superseded/withdrawn in this namespace (revived below), or legacy nodes
    // outside the namespace with the same client key. A few are looked up by key; many use one
    // project-wide scan of the snapshot's node types, so a first sync costs pages, not N requests.
    let mut absent: Vec<String> = Vec::new();
    let mut absent_set: HashSet<&str> = HashSet::new();
    for n in &snapshot.nodes {
        if !by_key.contains_key(&n.client_key) && absent_set.insert(&n.client_key) {
            absent.push(n.client_key.clone());
        }
    }
    if !absent.is_empty() {
        let mut candidates: OrderedMap<Vec<RemoteNode>> = OrderedMap::default();
        let mut offer = |n: RemoteNode| {
            let key = n.node.client_key.clone();
            if absent_set.contains(key.as_str()) {
                match candidates.get_mut(&key) {
                    Some(list) => list.push(n),
                    None => candidates.insert(key, vec![n]),
                }
            }
        };
        if absent.len() <= KEY_LOOKUP_MAX {
            for start in (0..absent.len()).step_by(KEY_LOOKUP_CONCURRENCY) {
                let end = (start + KEY_LOOKUP_CONCURRENCY).min(absent.len());
                let results =
                    futures_util::future::try_join_all(absent[start..end].iter().map(|key| {
                        api.all_owned(vec![
                            ("client_key".to_string(), key.clone()),
                            ("include_inactive".to_string(), "true".to_string()),
                        ])
                    }))
                    .await?;
                for result in results {
                    result.nodes.into_iter().for_each(&mut offer);
                }
            }
        } else {
            let mut types: Vec<&str> = Vec::new();
            for n in &snapshot.nodes {
                if !types.contains(&n.node_type.as_str()) {
                    types.push(&n.node_type);
                }
            }
            let types = types.join(",");
            let result = api
                .all(&[("types", types.as_str()), ("include_inactive", "true")])
                .await?;
            result.nodes.into_iter().for_each(&mut offer);
        }
        for (key, list) in candidates.iter() {
            let inside: Vec<&RemoteNode> = list
                .iter()
                .filter(|n| n.node.namespace == namespace)
                .collect();
            let pool: Vec<&RemoteNode> = if inside.is_empty() {
                list.iter().collect()
            } else {
                inside
            };
            match pool.as_slice() {
                [only] => {
                    by_key.insert(key.clone(), (*only).clone());
                }
                _ => return Err(ApiError::Msg(format!("Ambiguous client key {key}"))),
            }
        }
    }
    let mut ids: HashMap<String, String> = anchors.clone();
    for (key, n) in &by_key {
        ids.insert(key.clone(), n.id.clone());
    }
    let desired: HashSet<&str> = snapshot
        .nodes
        .iter()
        .map(|n| n.client_key.as_str())
        .collect();
    let mut revisions: Vec<Revision> = Vec::new();
    let fresh: Vec<NodeInput> = snapshot
        .nodes
        .iter()
        .filter(|n| !by_key.contains_key(&n.client_key))
        .cloned()
        .collect();
    for n in &snapshot.nodes {
        if let Some(old) = by_key.get(&n.client_key) {
            if comparable(n) != comparable(&old.node) || old.lifecycle != "active" {
                revisions.push(Revision {
                    node_id: old.id.clone(),
                    expected_revision: old.revision,
                    title: Some(n.title.clone()),
                    body: Some(n.body.clone()),
                    status: n.status.clone().filter(|s| !s.is_empty()),
                    properties: Some(n.properties.clone()),
                    provenance: n.provenance.clone(),
                    derivation: Some(n.derivation.clone()),
                    lifecycle: Some("active".into()),
                    reason: None,
                });
            }
        }
    }
    if supersede {
        for old in &existing {
            if !desired.contains(old.node.client_key.as_str()) && old.lifecycle == "active" {
                revisions.push(Revision {
                    node_id: old.id.clone(),
                    expected_revision: old.revision,
                    lifecycle: Some("superseded".into()),
                    reason: Some("Absent from repository snapshot".into()),
                    provenance: old.node.provenance.clone(),
                    ..Revision::default()
                });
            }
        }
    }
    let mut contributions = 0usize;
    let make_nodes = |nodes: &[NodeInput]| Contribution {
        nodes: nodes.to_vec(),
        ..empty()
    };
    for batch in chunks(&fresh, make_nodes, BATCH_ITEMS)? {
        for (group, receipt) in submit_batch(api, &batch, make_nodes).await? {
            contributions += 1;
            if receipt.node_ids.len() != group.len() {
                return Err(ApiError::msg("Receipt node mapping incomplete"));
            }
            for (n, id) in group.iter().zip(&receipt.node_ids) {
                if id.is_empty() {
                    return Err(ApiError::msg("Missing node receipt id"));
                }
                ids.insert(n.client_key.clone(), id.clone());
            }
        }
    }
    let make_revisions = |revisions: &[Revision]| Contribution {
        revisions: revisions.to_vec(),
        ..empty()
    };
    for batch in chunks(&revisions, make_revisions, BATCH_ITEMS)? {
        contributions += submit_batch(api, &batch, make_revisions).await?.len();
    }
    // A revived node (here or elsewhere) can bring back edges no delta reports: read them in full.
    let revived = !steady
        || snapshot.nodes.iter().any(|n| {
            by_key
                .get(&n.client_key)
                .is_some_and(|old| old.lifecycle != "active")
        });
    let mut current_edges: OrderedMap<RemoteEdge> = OrderedMap::default();
    for e in api.edge_heads(namespace, revived).await? {
        current_edges.insert(e.id.clone(), e);
    }
    let mut desired_edges = Vec::with_capacity(snapshot.edges.len());
    for e in &snapshot.edges {
        let (Some(from), Some(to)) = (
            ids.get(&e.from).filter(|s| !s.is_empty()),
            ids.get(&e.to).filter(|s| !s.is_empty()),
        ) else {
            return Err(ApiError::msg("Unresolved edge endpoint"));
        };
        let mut properties = e.properties.clone();
        properties.insert("contextNamespace".into(), Value::String(namespace.into()));
        desired_edges.push(EdgeInput {
            from: from.clone(),
            to: to.clone(),
            properties,
            ..e.clone()
        });
    }
    let mut grouped: OrderedMap<EdgeInput> = OrderedMap::default();
    for edge in desired_edges {
        let key = key_of(&edge);
        match grouped.get_mut(&key) {
            Some(old) => {
                if stable(&Value::Object(old.properties.clone()))
                    != stable(&Value::Object(edge.properties.clone()))
                    || old.derivation != edge.derivation
                {
                    return Err(ApiError::msg("Ambiguous duplicate relationship metadata"));
                }
                old.provenance.extend(edge.provenance);
            }
            None => grouped.insert(key, edge),
        }
    }
    let edges: Vec<EdgeInput> = grouped
        .into_values()
        .map(|edge| {
            let mut sources: OrderedMap<Location> = OrderedMap::default();
            for locator in &edge.provenance {
                let key = stable(&json!([locator.repo, locator.commit, locator.path]));
                let merged = match sources.get(&key) {
                    Some(old) => Location {
                        start_line: old.start_line.min(locator.start_line),
                        end_line: old.end_line.max(locator.end_line),
                        ..locator.clone()
                    },
                    None => locator.clone(),
                };
                sources.insert(key, merged);
            }
            let mut provenance: Vec<Location> = sources.into_values().collect();
            provenance.sort_by(|a, b| locale_cmp(&stable(&to_value(a)), &stable(&to_value(b))));
            EdgeInput { provenance, ..edge }
        })
        .collect();
    let active: HashSet<String> = current_edges
        .values()
        .filter(|e| e.lifecycle == "active")
        .map(key_of_remote)
        .collect();
    let wanted: HashSet<String> = edges.iter().map(key_of).collect();
    let missing: Vec<EdgeInput> = edges
        .iter()
        .filter(|e| !active.contains(&key_of(e)))
        .cloned()
        .collect();
    // The server serializes contributions for a project. Keep dependent writes and retries ordered.
    let make_edges = |edges: &[EdgeInput]| Contribution {
        edges: edges.to_vec(),
        ..empty()
    };
    for batch in chunks(&missing, make_edges, EDGE_BATCH_ITEMS)? {
        contributions += submit_batch(api, &batch, make_edges).await?.len();
    }
    let in_namespace = |e: &&RemoteEdge| {
        e.lifecycle == "active"
            && e.edge
                .properties
                .get("contextNamespace")
                .and_then(Value::as_str)
                == Some(namespace)
    };
    let mut ours: Vec<&RemoteEdge> = current_edges.values().filter(in_namespace).collect();
    ours.sort_by(|a, b| locale_cmp(&a.id, &b.id));
    let mut active_by_key: HashMap<String, &RemoteEdge> = HashMap::new();
    let mut duplicate_ids: HashSet<&str> = HashSet::new();
    for edge in ours {
        match active_by_key.entry(key_of_remote(edge)) {
            std::collections::hash_map::Entry::Occupied(_) => {
                duplicate_ids.insert(&edge.id);
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(edge);
            }
        }
    }
    let mut updated: Vec<EdgeRevision> = Vec::new();
    for edge in &edges {
        if let Some(old) = active_by_key.get(&key_of(edge)) {
            let before = stable(&json!([
                without_commit(&old.edge.provenance),
                old.edge.derivation,
                old.edge.properties
            ]));
            let after = stable(&json!([
                without_commit(&edge.provenance),
                edge.derivation,
                edge.properties
            ]));
            if before != after {
                updated.push(EdgeRevision {
                    edge_id: old.id.clone(),
                    expected_revision: old.revision,
                    provenance: edge.provenance.clone(),
                    derivation: Some(edge.derivation.clone()),
                    properties: Some(edge.properties.clone()),
                    lifecycle: "active".into(),
                    reason: "Repository snapshot metadata changed".into(),
                });
            }
        }
    }
    let mut edge_revisions: Vec<EdgeRevision> = current_edges
        .values()
        .filter(in_namespace)
        .filter(|e| !wanted.contains(&key_of_remote(e)) || duplicate_ids.contains(e.id.as_str()))
        .map(|e| EdgeRevision {
            edge_id: e.id.clone(),
            expected_revision: e.revision,
            provenance: e.edge.provenance.clone(),
            lifecycle: "superseded".into(),
            reason: if duplicate_ids.contains(e.id.as_str()) {
                "Duplicate relationship consolidated with retained provenance"
            } else {
                "Absent from repository snapshot"
            }
            .into(),
            properties: None,
            derivation: None,
        })
        .collect();
    edge_revisions.extend(updated);
    let make_edge_revisions = |edge_revisions: &[EdgeRevision]| Contribution {
        edge_revisions: edge_revisions.to_vec(),
        ..empty()
    };
    for batch in chunks(&edge_revisions, make_edge_revisions, EDGE_BATCH_ITEMS)? {
        contributions += submit_batch(api, &batch, make_edge_revisions).await?.len();
    }
    Ok(contributions)
}

fn key_of_remote(e: &RemoteEdge) -> String {
    key_of(&e.edge)
}

/// What `sync_snapshot` needs to know about an extraction besides its nodes and edges.
#[derive(Debug, Clone)]
pub struct SyncInfo<'a> {
    pub project: &'a str,
    pub repo: &'a str,
    pub commit: &'a str,
    pub namespace: &'a str,
    /// The extractor's summary object (`dirty`, `files`, `symbols`, `edges`, `skipped`, `parseErrors`).
    pub summary: &'a Value,
}

fn json_string(text: &str) -> String {
    Value::String(text.into()).to_string()
}

async fn git_state_path(root: &Path) -> Result<PathBuf, ApiError> {
    let run = tokio::process::Command::new("git")
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "cboard-context.json",
        ])
        .current_dir(root)
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(120), run)
        .await
        .map_err(|_| ApiError::msg("git rev-parse timed out"))?
        .map_err(|e| ApiError::Msg(format!("git rev-parse failed: {e}")))?;
    if !output.status.success() {
        return Err(ApiError::msg("git rev-parse failed"));
    }
    Ok(PathBuf::from(
        String::from_utf8_lossy(&output.stdout).trim(),
    ))
}

fn count(counts: Option<&Value>) -> String {
    let parts: Vec<String> = counts
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, n)| {
            n.as_f64()
                .filter(|n| *n > 0.0)
                .map(|n| format!("{name} {n}"))
        })
        .collect();
    if parts.is_empty() {
        "none".into()
    } else {
        parts.join(", ")
    }
}

/// What `cli.ts sync()` does once the snapshot is extracted: reconcile, write the state file
/// atomically (`state_path`, or `git rev-parse --git-path cboard-context.json` in `root`), print
/// the JSON summary line to `out` and the human summary to `err`. The state digest hashes
/// `{repo,commit,namespace,nodes,edges,summary}` like the JS extraction object.
pub async fn sync_snapshot(
    api: &ContextApi,
    snapshot: &Snapshot,
    info: &SyncInfo<'_>,
    state_path: Option<&Path>,
    root: &Path,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Reconciled, ApiError> {
    let contributions = reconcile_contributions(
        api,
        snapshot,
        info.namespace,
        true,
        &HashMap::new(),
        &HashMap::new(),
    )
    .await?;
    let io = |what: &str, e: std::io::Error| ApiError::Msg(format!("{what}: {e}"));
    let ser = |e: serde_json::Error| ApiError::Msg(e.to_string());
    let whole = format!(
        r#"{{"repo":{},"commit":{},"namespace":{},"nodes":{},"edges":{},"summary":{}}}"#,
        json_string(info.repo),
        json_string(info.commit),
        json_string(info.namespace),
        serde_json::to_string(&snapshot.nodes).map_err(ser)?,
        serde_json::to_string(&snapshot.edges).map_err(ser)?,
        info.summary,
    );
    let digest = hex_sha256(&whole);
    let state = match state_path {
        Some(path) => std::path::absolute(path).map_err(|e| io("state path", e))?,
        None => git_state_path(root).await?,
    };
    if let Some(dir) = state.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io("cannot create the state directory", e))?;
    }
    let temporary = PathBuf::from(format!("{}.{}.tmp", state.display(), std::process::id()));
    let content = format!(
        r#"{{"project":{},"repo":{},"commit":{},"digest":"{digest}"}}"#,
        json_string(info.project),
        json_string(info.repo),
        json_string(info.commit),
    );
    std::fs::write(&temporary, content)
        .and_then(|()| std::fs::rename(&temporary, &state))
        .map_err(|e| {
            let _ = std::fs::remove_file(&temporary);
            io("cannot write the state file", e)
        })?;
    writeln!(
        out,
        r#"{{"commit":{},"nodes":{},"edges":{},"contributions":{contributions},"summary":{}}}"#,
        json_string(info.commit),
        snapshot.nodes.len(),
        snapshot.edges.len(),
        info.summary,
    )
    .map_err(|e| io("stdout", e))?;
    let summary = info.summary;
    if summary.get("dirty").and_then(Value::as_bool) == Some(true) {
        let _ = writeln!(err, "uncommitted changes were not synced (HEAD was read)");
    }
    let number = |key: &str| summary.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let parse_errors = summary
        .get("parseErrors")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "none".into());
    let _ = writeln!(
        err,
        "files by language: {}; symbols {}; edges {}; skipped: {}; parse errors: {parse_errors}",
        count(summary.get("files")),
        number("symbols"),
        number("edges"),
        count(summary.get("skipped")),
    );
    Ok(Reconciled {
        contributions,
        digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn locale_order_puts_lowercase_first_and_ignores_case_before_it() {
        assert_eq!(locale_cmp("a", "B"), Ordering::Less);
        assert_eq!(locale_cmp("a", "A"), Ordering::Less);
        assert_eq!(locale_cmp("B", "a"), Ordering::Greater);
        assert_eq!(locale_cmp("a-b", "a1"), Ordering::Less);
        assert_eq!(locale_cmp("a1", "ab"), Ordering::Less);
        assert_eq!(locale_cmp("ab", "abc"), Ordering::Less);
    }

    #[test]
    fn stable_sorts_keys_and_drops_nothing() {
        let v = json!({"b": [1, {"z": 1, "a": null}], "a": "x"});
        assert_eq!(stable(&v), r#"{"a":"x","b":[1,{"a":null,"z":1}]}"#);
    }

    #[test]
    fn uuid_check_and_token_debug() {
        assert!(is_uuid("019a4000-0000-7000-8000-000000000011"));
        assert!(!is_uuid("nope") && !is_uuid("019a4000-0000-7000-8000-00000000001"));
        assert_eq!(format!("{:?}", Token::new("s3cret")), "Token(<redacted>)");
    }

    #[test]
    fn rejects_unsafe_servers() {
        let id = "019a4000-0000-7000-8000-000000000011";
        for server in [
            "http://example.com",
            "ftp://x",
            "https://u:p@x.example",
            "https://x.example/?a=1",
            "nope",
        ] {
            assert!(
                ContextApi::new(server, id, Token::new("t"), ContextApiOptions::default()).is_err(),
                "{server}"
            );
        }
        assert!(ContextApi::new(
            "http://[::1]:1",
            id,
            Token::new("t"),
            ContextApiOptions::default()
        )
        .is_ok());
        assert!(ContextApi::new(
            "http://127.0.0.1:1",
            "x",
            Token::new("t"),
            ContextApiOptions::default()
        )
        .is_err());
    }
}
