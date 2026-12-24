//! SessionStart hook: checks that this repository can reach its cboard graph (token present and
//! accepted, configured project visible). Port of `scripts/cboard-kit/connect-check.js`.
//! Never starts anything and never prints the token.

use std::path::Path;
use std::time::Duration;

use futures_util::future::join_all;
use serde_json::{json, Value};

use super::config::{
    is_git_repo, locate_root, read_token, resolve_config, token_fix, Env, KitConfig, CONFIG_FILE,
};
use super::mcp::{
    describe_whoami, fetch_whoami, http_client, mcp_call, mcp_call_local, McpErrorKind,
    DEFAULT_TIMEOUT_MS, LOGIN_COMMAND,
};
use super::references::check_reference;
use super::wait::{retry_wake, WakeOptions};

/// The hosted service may need up to a minute to wake from idle; retry with backoff within this
/// budget (the hook timeout is 120 s).
const HOSTED_WAKE_MS: u64 = 90_000;

const RESEARCH_ONLY: &str =
    "research-only mode (no repository here; code sync and docs sync are not used)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub code: i32,
    pub message: String,
}

/// `timeout_ms`: per-request limit (default: the wake attempt, else 5 s). `wake`: retry options.
#[derive(Clone, Default)]
pub struct CheckOptions {
    pub timeout_ms: Option<u64>,
    pub wake: Option<WakeOptions>,
    /// LEGACY hosted client (see `kit`): probe with a token and `list_projects` even on a loopback URL.
    /// Tests drive it through a local mock; the CLI never sets it.
    pub hosted_probe: bool,
}

pub async fn connect_check(env: Env<'_>, root: &Path, options: &CheckOptions) -> CheckResult {
    let config = match resolve_config(env, root, true) {
        Ok(config) => config,
        Err(e) => {
            return CheckResult {
                code: 1,
                message: e.to_string(),
            }
        }
    };
    let checked = check_main(&config, env, options).await;
    let main = if checked.code == 0 && !is_git_repo(root) {
        CheckResult {
            code: checked.code,
            message: format!("{}; {RESEARCH_ONLY}", checked.message),
        }
    } else {
        checked
    };
    if config.references.is_empty() {
        return main;
    }
    let refs = join_all(
        config
            .references
            .iter()
            .map(|r| check_reference(&config.api, r, options.timeout_ms)),
    )
    .await;
    let mut lines = vec![main.message.clone()];
    lines.extend(refs.iter().map(|r| r.message.clone()));
    CheckResult {
        code: if main.code != 0 || refs.iter().any(|r| !r.ok) {
            1
        } else {
            0
        },
        message: lines.join("\n"),
    }
}

pub use crate::api::LOCAL_AUTH_REQUIRED;

async fn check_main(config: &KitConfig, env: Env<'_>, options: &CheckOptions) -> CheckResult {
    if !config.hosted && !options.hosted_probe {
        return check_local(config, options).await;
    }
    let fail = |message: String| CheckResult { code: 1, message };
    let token = read_token(config, env);
    if token.expose().is_empty() {
        return fail(format!("token missing; {}", token_fix(config)));
    }
    let mut wake = options.wake.clone().unwrap_or_default();
    let budget_ms = wake
        .budget_ms
        .unwrap_or(if config.hosted { HOSTED_WAKE_MS } else { 0 });
    wake.budget_ms = Some(budget_ms);
    let listed = retry_wake(
        |attempt_ms| {
            let timeout = options.timeout_ms.unwrap_or(if budget_ms > 0 {
                attempt_ms
            } else {
                DEFAULT_TIMEOUT_MS
            });
            mcp_call(&config.api, &token, "list_projects", json!({}), timeout)
        },
        &wake,
    )
    .await;
    let projects: Vec<Value> = match listed {
        Ok(listed) => listed
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(error) if error.kind == McpErrorKind::Unauthorized => {
            return fail(format!(
                "token rejected (expired or revoked); log in again: {LOGIN_COMMAND}, or {}",
                token_fix(config)
            ))
        }
        Err(error) if error.kind == McpErrorKind::Error && !error.transient => {
            return fail(format!("graph server error: {}", error.message))
        }
        Err(_) => {
            return fail(if budget_ms > 0 {
                format!(
                    "hosted service did not wake within {} s ({}); retry in a minute, or check the service",
                    (budget_ms as f64 / 1000.0).round() as u64,
                    config.api
                )
            } else {
                format!(
                    "graph unreachable ({}); retry, or check the service",
                    config.api
                )
            })
        }
    };
    let id_of = |p: &Value| p.get("id").and_then(Value::as_str).map(String::from);
    if let Some(project) = &config.project_id {
        if !projects.iter().any(|p| id_of(p).as_ref() == Some(project)) {
            return fail(format!(
                "connected to {}, but project {project} is not visible to this token: project not found or deleted; {}",
                config.api,
                token_fix(config)
            ));
        }
    }
    // Optional: an older server lacks whoami; any failure keeps the plain message. One short try only.
    let me = fetch_whoami(mcp_call(
        &config.api,
        &token,
        "whoami",
        json!({}),
        options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS),
    ))
    .await;
    let info = me.as_ref().map(describe_whoami);
    let archived = projects.iter().any(|p| {
        id_of(p) == config.project_id && p.get("archived").and_then(Value::as_bool) == Some(true)
    });
    let head = if archived {
        "CONNECTED (archived, read-only)"
    } else if info.as_ref().is_some_and(|i| i.read_only) {
        "CONNECTED (read-only): you can query, not contribute"
    } else {
        "CONNECTED"
    };
    let tail = info
        .as_ref()
        .filter(|i| !i.warning.is_empty())
        .map(|i| format!("; {}", i.warning))
        .unwrap_or_default();
    CheckResult {
        code: 0,
        message: format!("{head} ({}/mcp){tail}", config.api),
    }
}

/// The local server (desktop app or `cboard serve`): tokenless, scoped to its open project, and
/// without `list_projects`. Checks /healthz, then `whoami` names the configured project.
async fn check_local(config: &KitConfig, options: &CheckOptions) -> CheckResult {
    let fail = |message: String| CheckResult { code: 1, message };
    let timeout = options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    let Some(configured) = config.project_id.as_deref().filter(|p| !p.is_empty()) else {
        return fail(format!("no project configured in {CONFIG_FILE}"));
    };
    let health = http_client()
        .get(format!("{}/healthz", config.api))
        .timeout(Duration::from_millis(timeout))
        .send()
        .await;
    match health {
        Err(_) => {
            return fail(format!(
                "graph unreachable ({}); start the cboard desktop app or run `cboard serve`",
                config.api
            ))
        }
        Ok(r) if r.status().as_u16() == 401 || r.status().as_u16() == 403 => {
            return fail(LOCAL_AUTH_REQUIRED.to_string())
        }
        Ok(r) if !r.status().is_success() => {
            return fail(format!(
                "graph server unhealthy (HTTP {}) at {}",
                r.status().as_u16(),
                config.api
            ))
        }
        Ok(_) => {}
    }
    let me = match mcp_call_local(&config.api, Some(configured), "whoami", json!({}), timeout).await {
        Ok(me) => me,
        Err(e) => {
            return fail(match e.kind {
                McpErrorKind::Unreachable => format!(
                    "graph unreachable ({}); start the cboard desktop app or run `cboard serve`",
                    config.api
                ),
                McpErrorKind::Unauthorized => LOCAL_AUTH_REQUIRED.to_string(),
                McpErrorKind::Error if e.code.as_deref() == Some("NO_ACTIVE_PROJECT") => {
                    format!("the local server has no open project; open {configured} in cboard")
                }
                McpErrorKind::Error if e.code.as_deref() == Some("PROJECT_NOT_FOUND") => format!(
                    "project {configured} is not on the local server at {}; open or create it in cboard, or rerun `cboard connect --project <id>`",
                    config.api
                ),
                McpErrorKind::Error if e.code.as_deref() == Some("BAD_PROJECT") => {
                    format!("the local server refused project {configured} (X-Cboard-Project); check projectId in {CONFIG_FILE}")
                }
                McpErrorKind::Error => format!("graph server error: {}", e.message),
            })
        }
    };
    let data = me.get("data").filter(|d| !d.is_null()).unwrap_or(&me);
    let open = data
        .pointer("/project/id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !open.eq_ignore_ascii_case(configured) {
        return fail(format!(
            "connected to {}, but the server's open project is {open}, not {configured}; open {configured} in cboard",
            config.api
        ));
    }
    CheckResult {
        code: 0,
        message: format!("CONNECTED ({}/mcp)", config.api),
    }
}

/// `cboard check`: prints `cboard graph: <message>` on stderr; exit 1 when not connected.
pub async fn run_check(_argv: &[String]) -> i32 {
    let root = locate_root(&std::env::current_dir().unwrap_or_default());
    let result = connect_check(&super::config::process_env, &root, &CheckOptions::default()).await;
    eprintln!("cboard graph: {}", result.message);
    result.code
}
