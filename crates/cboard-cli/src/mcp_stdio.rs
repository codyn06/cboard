//! `cboard mcp`: a stdio MCP server for the repository the agent works in.
//!
//! Online it forwards every request to the cboard server (`POST {server}/mcp`), so the desktop app's
//! live notifications fire as for any HTTP client. Only for a *local* project, and only when no local
//! server answers `/healthz`, it opens `cboard.db` and answers in-process. A hosted project never falls
//! back to a database: an unreachable hosted server is a JSON-RPC error. It never starts a server and
//! never binds a port. stdout carries JSON-RPC only; every diagnostic goes to stderr.

use crate::{config::McpConfig, migrate::DB_FILE};
use cboard_context::kit::{
    config::{find_root, read_token, resolve_config, token_fix, DEFAULT_SERVER},
    mcp::{local_healthy, post_rpc, McpErrorKind},
    util::dotenv_env,
};
use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_server::{
    app::AppState,
    build_app_with_state, ensure_local_user,
    mcp::{
        tools_graph::Binding,
        transport::{initialize_result, reply, LOCAL_MCP_AGENT_ID},
    },
    ServerConfig,
};
use cboard_storage::{access::Principal, Db};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{BufRead, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

/// A local server that does not answer `/healthz` this fast is treated as not running.
const HEALTH_TIMEOUT: Duration = Duration::from_millis(400);
/// Minimum interval between `/healthz` probes while running offline in-process.
const DEFAULT_HEALTH_COOLDOWN: Duration = Duration::from_secs(12);
/// One forwarded request (a hosted server may need to wake up).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a client gets to answer `roots/list`.
const ROOTS_TIMEOUT: Duration = Duration::from_secs(3);
const SERVER_ERROR: i64 = -32000;
const PARSE_ERROR: i64 = -32700;

/// The project a session talks to, resolved from the workspace.
#[derive(Debug, Clone)]
struct Target {
    api: String,
    /// The repository's project; None outside a bound repository (the project open in the window).
    project: Option<String>,
    hosted: bool,
    token: Option<cboard_context::api::Token>,
    /// `.cboard.json` is unusable: every request answers with this.
    error: Option<String>,
}

impl Target {
    fn same_binding(&self, other: &Self) -> bool {
        self.api == other.api && self.project == other.project && self.hosted == other.hosted
    }
}

fn resolve_target(root: Option<&Path>) -> Target {
    let unbound = || Target {
        api: DEFAULT_SERVER.to_string(),
        project: None,
        hosted: false,
        token: None,
        error: None,
    };
    let Some(root) = root else {
        return unbound();
    };
    let env = dotenv_env(root);
    match resolve_config(&*env, root, true) {
        Err(e) => Target {
            error: Some(format!("cboard: {e}")),
            ..unbound()
        },
        Ok(config) => {
            let token = config.hosted.then(|| read_token(&config, &*env));
            let error = token
                .as_ref()
                .filter(|t| t.expose().is_empty())
                .map(|_| format!("cboard: no token; {}", token_fix(&config)));
            Target {
                api: config.api.clone(),
                project: config.project_id.as_deref().map(str::to_ascii_lowercase),
                hosted: config.hosted,
                token,
                error,
            }
        }
    }
}

/// A `file://` URI as a path: percent-escapes decoded, `/C:/x` as `C:/x`.
fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let escape = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(b) = escape {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let text = String::from_utf8(out).ok()?;
    let b = text.as_bytes();
    let text = if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        text[1..].to_string()
    } else {
        text
    };
    (!text.is_empty()).then(|| PathBuf::from(text))
}

/// The nearest `.cboard.json` at or above the first workspace root that has one, else above the
/// working directory.
fn bound_root(roots: &[PathBuf], cwd: &Path) -> Option<PathBuf> {
    roots
        .iter()
        .find_map(|r| find_root(r))
        .or_else(|| find_root(cwd))
}

fn rpc_error(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

struct Session {
    data_dir: PathBuf,
    explicit_data_dir: bool,
    health_cooldown: Duration,
    last_health_check: Option<Instant>,
    client_has_roots: bool,
    next_roots_id: u64,
    target: Option<Target>,
    state: Option<Arc<AppState>>,
    pending: VecDeque<String>,
}

fn emit(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

fn note(message: &str) {
    eprintln!("cboard mcp: {message}");
}

impl Session {
    fn target(&mut self) -> &Target {
        let explicit = self.explicit_data_dir;
        self.target.get_or_insert_with(|| {
            let cwd = std::env::current_dir().unwrap_or_default();
            let target = resolve_target(bound_root(&[], &cwd).as_deref());
            note_target(&target, explicit);
            target
        })
    }

    /// After `notifications/initialized` or `notifications/roots/list_changed`: ask a
    /// roots-capable client where its workspace is and rebind if the resolved target changed.
    async fn discover_workspace(&mut self, rx: &mut mpsc::UnboundedReceiver<String>) {
        let req_id = format!("cboard-roots-{}", self.next_roots_id);
        self.next_roots_id += 1;
        emit(&json!({"jsonrpc": "2.0", "id": req_id, "method": "roots/list"}));
        let deadline = tokio::time::Instant::now() + ROOTS_TIMEOUT;
        let mut roots = Vec::new();
        loop {
            let Ok(Some(line)) = tokio::time::timeout_at(deadline, rx.recv()).await else {
                note("the client did not answer roots/list; using the working directory");
                break;
            };
            let message: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            if message["id"] == req_id && message.get("method").is_none() {
                roots = message["result"]["roots"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r["uri"].as_str().and_then(file_uri_path))
                    .collect();
                break;
            }
            self.pending.push_back(line);
        }
        let cwd = std::env::current_dir().unwrap_or_default();
        let target = resolve_target(bound_root(&roots, &cwd).as_deref());
        match &self.target {
            Some(prev) if !prev.same_binding(&target) => {
                // Drop any cached offline SQLite handle so it is never held across a rebind or
                // used for a hosted target.
                self.state = None;
                self.last_health_check = None;
                note("workspace roots changed; rebinding");
                note_target(&target, self.explicit_data_dir);
            }
            None => note_target(&target, self.explicit_data_dir),
            Some(_) => {}
        }
        self.target = Some(target);
    }

    /// The in-process server of the offline path, opened on first use.
    fn offline_state(&mut self) -> Result<Arc<AppState>, String> {
        if let Some(state) = &self.state {
            return Ok(Arc::clone(state));
        }
        std::fs::create_dir_all(&self.data_dir)
            .map_err(|e| format!("cannot create {}: {e}", self.data_dir.display()))?;
        let db = Db::open(self.data_dir.join(DB_FILE)).map_err(|e| e.to_string())?;
        cboard_server::migrate_all(&db).map_err(|e| e.to_string())?;
        let user = ensure_local_user(&db, &SystemIdGen as &dyn IdGen, SystemClock.now())
            .map_err(|e| e.to_string())?;
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|e| format!("no system randomness: {e}"))?;
        let mut cfg = ServerConfig::new(Arc::new(db), key.to_vec(), user);
        // No relay loops or catch-up: this process answers a few calls and exits.
        cfg.start_background = false;
        let (_router, state) = build_app_with_state(cfg).map_err(|e| e.to_string())?;
        self.state = Some(Arc::clone(&state));
        Ok(state)
    }

    async fn forward(&mut self, request: &Value) -> Option<Value> {
        let id = request["id"].clone();
        let target = self.target().clone();
        if let Some(error) = &target.error {
            return Some(rpc_error(&id, SERVER_ERROR, error.clone()));
        }
        if target.hosted {
            if self.explicit_data_dir {
                return Some(rpc_error(
                    &id,
                    SERVER_ERROR,
                    "cboard: --data-dir cannot be used with a hosted project",
                ));
            }
            // A hosted token is project-scoped; never fall back to a local database.
            let answer = post_rpc(
                &target.api,
                target.token.as_ref(),
                None,
                request,
                REQUEST_TIMEOUT,
            )
            .await;
            return match answer {
                Ok(Some(value)) => Some(value),
                Ok(None) => None,
                Err(e) => Some(rpc_error(
                    &id,
                    SERVER_ERROR,
                    format!(
                        "cboard hosted server unreachable: {e}; not falling back to a local database"
                    ),
                )),
            };
        }

        // Explicit --data-dir enforces strict isolation: never probe or proxy to a running server.
        let try_http = if self.explicit_data_dir {
            false
        } else if self.state.is_some() {
            let due = self
                .last_health_check
                .is_none_or(|t| t.elapsed() >= self.health_cooldown);
            if due {
                let healthy = local_healthy(&target.api, HEALTH_TIMEOUT).await;
                self.last_health_check = Some(Instant::now());
                if healthy {
                    // Release SQLite so WAL auto-checkpointing is never blocked while the server
                    // handles live WS/relay updates.
                    self.state = None;
                    note(&format!(
                        "local server at {} is online; releasing local database and proxying over HTTP",
                        target.api
                    ));
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else if self.last_health_check.is_none() {
            let healthy = local_healthy(&target.api, HEALTH_TIMEOUT).await;
            self.last_health_check = Some(Instant::now());
            healthy
        } else {
            true
        };

        if try_http {
            let answer = post_rpc(
                &target.api,
                None,
                target.project.as_deref(),
                request,
                REQUEST_TIMEOUT,
            )
            .await;
            match answer {
                Ok(Some(value)) => return Some(value),
                Ok(None) => return None,
                Err(e) if e.kind == McpErrorKind::Unreachable => {
                    note(&format!(
                        "local server at {} unreachable ({e}); falling back to offline database",
                        target.api
                    ));
                    self.last_health_check = Some(Instant::now());
                }
                Err(e) => return Some(rpc_error(&id, SERVER_ERROR, format!("cboard server: {e}"))),
            }
        }

        // Offline, local only.
        let state = match self.offline_state() {
            Ok(state) => state,
            Err(e) => {
                return Some(rpc_error(
                    &id,
                    SERVER_ERROR,
                    format!(
                        "cboard: no server at {} and the local database cannot be opened: {e}",
                        target.api
                    ),
                ))
            }
        };
        let principal = Principal::LocalAgent {
            id: LOCAL_MCP_AGENT_ID.to_owned(),
            user_id: state.local_user.clone(),
        };
        let binding = target.project.map_or(Binding::Open, Binding::Project);
        let method = request["method"].as_str().unwrap_or_default();
        Some(reply(&state, &principal, &binding, id, method, &request["params"]).await)
    }

    /// The answer to one message, None for a notification.
    async fn handle(
        &mut self,
        message: Value,
        rx: &mut mpsc::UnboundedReceiver<String>,
    ) -> Option<Value> {
        let method = message["method"].as_str().map(str::to_owned);
        let has_id = message
            .get("id")
            .is_some_and(|i| i.is_string() || i.is_number());
        match (method.as_deref(), has_id) {
            (Some("initialize"), true) => {
                self.client_has_roots = message["params"]["capabilities"]["roots"].is_object();
                let id = message["id"].clone();
                Some(match initialize_result(&message["params"]) {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Err((code, text)) => rpc_error(&id, code, text),
                })
            }
            (Some("ping"), true) => {
                Some(json!({"jsonrpc": "2.0", "id": message["id"], "result": {}}))
            }
            (Some("notifications/initialized"), false)
            | (Some("notifications/roots/list_changed"), false) => {
                if self.client_has_roots {
                    self.discover_workspace(rx).await;
                }
                None
            }
            (Some(_), true) => self.forward(&message).await,
            // Other notifications, and responses to requests we did not send, need no answer.
            _ => None,
        }
    }

    async fn handle_line(&mut self, line: &str, rx: &mut mpsc::UnboundedReceiver<String>) {
        if line.trim().is_empty() {
            return;
        }
        match serde_json::from_str::<Value>(line) {
            Err(_) => emit(&rpc_error(&Value::Null, PARSE_ERROR, "Parse error")),
            Ok(Value::Array(batch)) => {
                let mut replies = Vec::new();
                for message in batch {
                    replies.extend(self.handle(message, rx).await);
                }
                if !replies.is_empty() {
                    emit(&Value::Array(replies));
                }
            }
            Ok(message) => {
                if let Some(answer) = self.handle(message, rx).await {
                    emit(&answer);
                }
            }
        }
    }
}

fn note_target(target: &Target, explicit_data_dir: bool) {
    match (&target.error, &target.project) {
        (Some(e), _) => note(e),
        (None, Some(p)) if explicit_data_dir && !target.hosted => note(&format!(
            "project {p} (in-process --data-dir; proxy disabled)"
        )),
        (None, None) if explicit_data_dir => {
            note("no .cboard.json found (in-process --data-dir; proxy disabled)")
        }
        (None, Some(p)) => note(&format!(
            "project {p} on {} ({})",
            target.api,
            if target.hosted { "hosted" } else { "local" }
        )),
        (None, None) => note(&format!(
            "no .cboard.json found; using the open project on {}",
            target.api
        )),
    }
}

/// CLI entrypoint for `cboard mcp`: serves until stdin closes.
pub async fn run(cfg: McpConfig) -> Result<(), String> {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    // A blocking reader thread: tokio's stdin would need another feature and cannot be cancelled.
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut session = Session {
        data_dir: cfg.data_dir,
        explicit_data_dir: cfg.explicit_data_dir,
        health_cooldown: cfg.health_cooldown.unwrap_or(DEFAULT_HEALTH_COOLDOWN),
        last_health_check: None,
        client_has_roots: false,
        next_roots_id: 1,
        target: None,
        state: None,
        pending: VecDeque::new(),
    };
    loop {
        let line = match session.pending.pop_front() {
            Some(line) => line,
            None => match rx.recv().await {
                Some(line) => line,
                None => return Ok(()),
            },
        };
        session.handle_line(&line, &mut rx).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_become_paths() {
        assert_eq!(
            file_uri_path("file:///C:/Users/me/my%20repo"),
            Some(PathBuf::from("C:/Users/me/my repo"))
        );
        assert_eq!(
            file_uri_path("file:///home/me/repo"),
            Some(PathBuf::from("/home/me/repo"))
        );
        assert_eq!(file_uri_path("https://example.com"), None);
        assert_eq!(file_uri_path("file://"), None);
        // A truncated escape is kept as typed.
        assert_eq!(file_uri_path("file:///a%2"), Some(PathBuf::from("/a%2")));
    }
}
