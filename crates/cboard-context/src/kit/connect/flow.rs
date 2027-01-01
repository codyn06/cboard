//! The login and goal halves of connect, and the command line. Port of the rest of \`scripts/cboard-connect.js\`.

use std::io::Write;
use std::path::Path;

use reqwest::Url;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::super::config::{
    is_local_host, is_trusted_server, is_uuid, read_config_file, read_token, resolve_config,
    token_fix, validate_repo_path, CONFIG_FILE, DEFAULT_SERVER, DEFAULT_TOKEN_ENV,
    DEFAULT_TOKEN_FILE, LOCAL_TOKEN_FILE,
};
use super::super::device::{device_login, DeviceOptions};
use super::super::mcp::{
    describe_whoami, fetch_whoami, http_client, mcp_call, mcp_call_local, McpErrorKind,
    DEFAULT_TIMEOUT_MS,
};
use super::super::util::{js_str, resolve};
use super::super::wait::{retry_wake, WakeOptions};
use super::{
    config_error, connect, json_text, server_origin, ConnectDeps, ConnectError, ConnectOptions,
    ConnectResult, Fail, RefWant, AGENTS_HEADER, CLIENTS,
};
use crate::api::Token;

pub const CONNECT_HELP: &str = "Usage: cboard connect [--project <uuid>] [--server <https url>] [--repo <path>]
                      [--no-hooks] [--no-agents] [--no-skill] [--no-login] [--renew] [--strict] [--client <name>]... [--codex]
                      [--goal \"<one line>\"] [--reference <projectId> --name <name>]...
                      [--remove-reference <name>]...

Hosted mode is retired: login, tokens, --renew and --reference are legacy and work only with an older hosted
server. To bind a repository to a local project, use \"cboard init\".

A local server needs no token and no login. Otherwise, without a usable token (none saved, or the server rejects it) connect logs in through your browser: it
prints a URL and a code, you approve and pick the project there, and the token is saved to the repository's
token file (kept out of Git; never printed). --no-login skips that and needs --project and an existing token.
--renew logs in again although the token works, and replaces the token file once the server accepts the new
token for the same project (not with --project or --no-login).

Writes .cboard.json, .mcp.json (its header helper runs \"cboard headers\"), the SessionStart hooks (they run
\"cboard check\" and \"cboard brief\"), an AGENTS.md block, the cboard-graph skill and a .gitattributes block.
No script is copied into .cboard/; an old JS kit left there is no longer used and is left in place.
Rerun to update. --client <gemini|agy|codex|cursor|vscode> (repeatable) registers that agent with the per-project OAuth URL
<server>/mcp/p/<projectId>; no token goes into its config. With a hosted server the agent signs in in the browser.
Codex is also trusted in ~/.codex/config.toml and, with a hosted server, signed in automatically (a terminal, no --no-login); agy runs \"agy mcp add\"
(or edits ~/.gemini/config/mcp_config.json); connect checks the result and prints one line per agent.
--codex is the same as --client codex.
--goal creates (or, with a different text, revises) the project's one goal requirement node and remembers
its id in .cboard.json; a hosted server needs a token (graph:read, graph:contribute). Rerunning without --goal leaves it alone.
--reference <projectId> --name <name> (repeatable, in pairs) lets this repository read another project without
writing to it: it records the reference in .cboard.json, adds an MCP server \"cboard-ref-<name>\" and expects a
graph:read token for that project in .cboard/ref-<name>.token (kept out of Git). The project owner must have
added you as a member. --remove-reference <name> removes it (the token file is left in place).
";

fn graph_env<'a>(
    deps: &'a ConnectDeps,
    server: &'a str,
) -> impl Fn(&str) -> Option<String> + Sync + 'a {
    move |name| {
        if name == "CBOARD_GRAPH_URL" {
            Some(server.to_string())
        } else {
            (deps.env)(name)
        }
    }
}

fn wake(deps: &ConnectDeps, hosted: bool) -> WakeOptions {
    WakeOptions {
        budget_ms: Some(if hosted { 60_000 } else { 0 }),
        sleep: deps.sleep.clone(),
        now: deps.now.clone(),
        ..WakeOptions::default()
    }
}

/// A file only its owner can read (a token).
fn write_secret(path: &Path, text: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(text.as_bytes())
}

/// Checks what connect registered, signs Codex in when the server has a sign-in and a terminal is
/// attached, and replaces the per-agent lines with the checked ones.
pub async fn finish_agents(
    result: ConnectResult,
    deps: &ConnectDeps,
    no_login: bool,
) -> ConnectResult {
    if result.agents.is_empty() {
        return result;
    }
    let url = format!(
        "{}/.well-known/oauth-protected-resource/mcp/p/{}",
        result.server, result.project_id
    );
    let discovery = async {
        let res = http_client()
            .get(&url)
            .timeout(deps.oauth_check_timeout)
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        let status = res.status();
        let body: Option<Value> = if status.is_success() {
            res.json().await.ok()
        } else {
            None
        };
        let suffix = format!("/mcp/p/{}", result.project_id);
        let offered = body
            .as_ref()
            .and_then(|b| b.get("resource"))
            .and_then(Value::as_str)
            .is_some_and(|r| r.ends_with(&suffix));
        Ok::<_, String>((status.as_u16(), offered))
    }
    .await;
    // The app and `cboard serve` have no sign-in, so asking for one would only fail.
    let no_sign_in = Url::parse(&result.server).is_ok_and(|u| is_local_host(&u))
        && !matches!(discovery, Ok((_, true)))
        && !local_wants_token(&result.server).await;
    let interactive = deps.is_interactive(true);
    let mut out: Vec<String> = Vec::new();
    for agent in &result.agents {
        if !agent.ok {
            out.push(agent.line(false));
            continue;
        }
        let mut checked = agent.verify(deps);
        if !no_sign_in && agent.can_login() && checked.signed_in == Some(false) {
            if interactive && !no_login {
                out.push("Codex: opening the browser to sign in...".to_string());
                if !agent.login(deps) {
                    out.push("Codex: sign-in did not finish.".to_string());
                }
                checked = agent.verify(deps);
            } else {
                out.push("Codex: to sign in, run in this repo: codex mcp login cboard".to_string());
            }
        }
        out.push(match checked.error {
            Some(reason) => agent.with_error(reason).line(false),
            None if no_sign_in => agent.line_without_sign_in(),
            None => agent.line(checked.signed_in == Some(true)),
        });
    }
    out.push(match discovery {
        Ok(_) if no_sign_in => "Server: local, no sign-in needed.".to_string(),
        Err(_) if no_sign_in => format!(
            "Server: nothing answers at {}. Start cboard before you use these agents; no sign-in is needed.",
            result.server
        ),
        Ok((_, true)) => "Server: OAuth sign-in is available for this project URL.".to_string(),
        Ok((status, false)) => format!("Server: no OAuth sign-in found for this project URL (HTTP {status}); sign-in will not work yet."),
        Err(e) => format!("Server: could not check OAuth sign-in ({e}); sign-in may not work yet."),
    });
    let mut lines = result.lines.clone();
    // Found by its header: lines may have been added above it since connect() returned.
    if let Some(at) = lines.iter().position(|l| l == AGENTS_HEADER) {
        let end = (at + 1 + result.agents.len()).min(lines.len());
        lines.splice(at + 1..end, out);
    }
    ConnectResult { lines, ..result }
}

struct Usable {
    status: &'static str,
    source: String,
    checked: bool,
}

/// Distinguishes missing and rejected tokens; a network failure is not a rejection.
/// LEGACY hosted client (see `kit`): uses `list_projects`.
async fn token_usable(
    repo: &Path,
    deps: &ConnectDeps,
    server: &str,
    token_rel: &str,
    project: Option<&str>,
) -> Usable {
    let usable = |source: &str, checked| Usable {
        status: "usable",
        source: source.to_string(),
        checked,
    };
    // CBOARD_GRAPH_URL stands in for the target server; the trust check below replaces resolve_config's.
    let overlay = graph_env(deps, server);
    // connect() reports the configuration problem as it always did.
    let Ok(config) = resolve_config(&overlay, repo, false) else {
        return usable("", false);
    };
    let mut at_rel = config.clone();
    at_rel.token_file = repo.join(token_rel);
    let mut token = read_token(&config, &*deps.env);
    if token.expose().is_empty() {
        token = read_token(&at_rel, &*deps.env);
    }
    if token.expose().is_empty() {
        return Usable {
            status: "missing",
            source: String::new(),
            checked: false,
        };
    }
    let custom = config.token_env != DEFAULT_TOKEN_ENV
        && (deps.env)(&config.token_env).is_some_and(|v| !v.trim().is_empty());
    let from_file = {
        let mut file_only = at_rel.clone();
        file_only.token_env = DEFAULT_TOKEN_ENV.to_string();
        !read_token(&file_only, &|_: &str| None).expose().is_empty()
    };
    let source = if custom {
        format!("${}", config.token_env)
    } else if from_file {
        token_rel.replace('\\', "/")
    } else {
        "$CBOARD_PAT".to_string()
    };
    // Never send a token to a server the user has not trusted; assume it works.
    let no_graph_url = |name: &str| {
        if name == "CBOARD_GRAPH_URL" {
            None
        } else {
            (deps.env)(name)
        }
    };
    if config.hosted && !is_trusted_server(server, &no_graph_url) {
        return usable(&source, false);
    }
    let (api, hosted) = (config.api.clone(), config.hosted);
    let listed = retry_wake(
        |attempt_ms| {
            let (api, token) = (api.clone(), token.clone());
            async move {
                mcp_call(
                    &api,
                    &token,
                    "list_projects",
                    json!({}),
                    if hosted { attempt_ms } else { 5000 },
                )
                .await
            }
        },
        &wake(deps, hosted),
    )
    .await;
    match listed {
        Ok(listed) => {
            let lacks = project.filter(|p| is_uuid(p)).is_some_and(|p| {
                listed
                    .get("data")
                    .and_then(Value::as_array)
                    .is_some_and(|data| {
                        !data.iter().any(|e| {
                            e.get("id").and_then(Value::as_str) == Some(p.to_lowercase().as_str())
                        })
                    })
            });
            Usable {
                status: if lacks { "wrong_project" } else { "usable" },
                source,
                checked: true,
            }
        }
        Err(e) if e.kind == McpErrorKind::Unauthorized => Usable {
            status: "rejected",
            source,
            checked: true,
        },
        Err(_) => usable(&source, false),
    }
}

/// True when a local server refuses calls without a token. The default one is tokenless; one that is
/// not running cannot say, and connect only writes files, so that is no reason to ask for a login.
async fn local_wants_token(server: &str) -> bool {
    mcp_call_local(server, None, "whoami", json!({}), DEFAULT_TIMEOUT_MS)
        .await
        .is_err_and(|e| e.kind == McpErrorKind::Unauthorized)
}

/// `connect`, preceded by the browser (device) login when there is no usable token and no --project.
/// The token is written to the repository's token file before `connect` runs, so it is kept out of Git.
/// `no_login` skips the token check and the login.
pub async fn connect_with_login(
    options: &ConnectOptions,
    deps: &ConnectDeps,
) -> Fail<ConnectResult> {
    let result = connect_and_login(options, deps).await?;
    Ok(finish_agents(result, deps, options.no_login).await)
}

async fn connect_and_login(options: &ConnectOptions, deps: &ConnectDeps) -> Fail<ConnectResult> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let repo = resolve(options.repo.as_deref().unwrap_or(&cwd));
    if options.renew && (options.project.is_some() || options.no_login) {
        return Err(ConnectError::new(
            "--renew logs in again; it cannot be combined with --project or --no-login",
        ));
    }
    // Removing a reference needs no token, so it never starts a login.
    if options.no_login || !options.remove_references.is_empty() || !repo.is_dir() {
        return connect(options, deps);
    }
    let existing = read_config_file(&repo).map_err(config_error)?;
    let get = |key: &str| existing.as_ref().and_then(|e| e.get(key));
    let server = server_origin(
        &options
            .server
            .clone()
            .or_else(|| {
                get("server")
                    .filter(|v| !v.is_null())
                    .map(|v| js_str(Some(v)))
            })
            .unwrap_or_else(|| DEFAULT_SERVER.to_string()),
    )?;
    let local = Url::parse(&server).is_ok_and(|u| is_local_host(&u));
    let configured = match get("tokenFile") {
        None if local => LOCAL_TOKEN_FILE.to_string(),
        None => DEFAULT_TOKEN_FILE.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => {
            return Err(ConnectError::new(format!(
                "{CONFIG_FILE}: tokenFile and tokenEnv must be strings"
            )))
        }
    };
    validate_repo_path(&repo, &configured, "tokenFile").map_err(config_error)?;
    let token_rel = if local {
        LOCAL_TOKEN_FILE.to_string()
    } else {
        configured
    };
    let existing_project = get("projectId")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .map(String::from);
    if options.renew && existing_project.is_none() {
        return Err(ConnectError::new(format!(
            "--renew needs a connected repository (projectId in {CONFIG_FILE})"
        )));
    }
    if local && !options.renew && !local_wants_token(&server).await {
        return connect(options, deps);
    }
    let mut status = "";
    if !options.renew {
        let found =
            token_usable(&repo, deps, &server, &token_rel, options.project.as_deref()).await;
        status = found.status;
        if status == "usable" {
            let mut result = connect(options, deps)?;
            if !found.source.is_empty() {
                let how = if found.checked {
                    "accepted by the server"
                } else {
                    "not checked: server not trusted or unreachable"
                };
                result.lines.insert(
                    0,
                    format!(
                        "Token: using {} ({how}); login skipped. To renew: cboard connect --renew.",
                        found.source
                    ),
                );
            }
            return Ok(result);
        }
    }
    if let Some(project) = &options.project {
        let reason = match status {
            "missing" => "is missing".to_string(),
            "rejected" => "was rejected by the server".to_string(),
            _ => format!("does not have access to project {project}"),
        };
        return Err(ConnectError::new(format!(
            "--project needs a usable token: token {reason} ({} or $CBOARD_PAT); rerun without --project to log in in the browser, or pass --no-login to write the configuration only",
            token_rel.replace('\\', "/")
        )));
    }
    let mut device = DeviceOptions::new(server.clone());
    device.print = deps.print.clone();
    device.open = deps.open_fn();
    device.sleep = deps.sleep.clone();
    device.now = deps.now.clone();
    device.wake_budget_ms = if local { 0 } else { 60_000 };
    let granted = device_login(&device)
        .await
        .map_err(|e| ConnectError::device(e.message))?;
    let token_file = repo.join(&token_rel);
    let io = |e: std::io::Error| ConnectError::new(format!("could not write the token file: {e}"));
    if let Some(dir) = token_file.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let shown = token_rel.replace('\\', "/");
    let with_project = ConnectOptions {
        project: Some(granted.project_id.clone()),
        ..options.clone()
    };
    if options.renew {
        let Some(old_project) = existing_project else {
            return Err(ConnectError::new("renew without a project"));
        };
        return renew_token(
            &granted.token,
            &granted.project_id,
            &old_project,
            &token_file,
            &shown,
            &repo,
            &server,
            deps,
            &with_project,
        )
        .await;
    }
    write_secret(&token_file, &format!("{}\n", granted.token.expose())).map_err(io)?;
    match connect(&with_project, deps) {
        Ok(mut result) => {
            result.lines.insert(
                0,
                format!(
                    "Logged in: token saved to {shown} (not shown), project {}.",
                    granted.project_id
                ),
            );
            Ok(result)
        }
        Err(e) => {
            // connect() adds the token path to .gitignore; if it fails first, do not leave a live token unignored.
            let _ = std::fs::remove_file(&token_file);
            Err(e)
        }
    }
}

/// Replaces the token file with a freshly granted token, only once the server accepts it for the same project.
/// LEGACY hosted client (see `kit`): uses `list_projects`.
#[allow(clippy::too_many_arguments)]
async fn renew_token(
    token: &Token,
    granted_project: &str,
    old_project: &str,
    token_file: &Path,
    shown: &str,
    repo: &Path,
    server: &str,
    deps: &ConnectDeps,
    options: &ConnectOptions,
) -> Fail<ConnectResult> {
    if granted_project != old_project {
        return Err(ConnectError::new(format!(
            "the new token belongs to a different project ({granted_project}) than {CONFIG_FILE} ({old_project}); the old token was kept"
        )));
    }
    let overlay = graph_env(deps, server);
    let config = resolve_config(&overlay, repo, false).map_err(config_error)?;
    let mut temporary = token_file.as_os_str().to_owned();
    temporary.push(format!(".tmp-{}", std::process::id()));
    let temporary = std::path::PathBuf::from(temporary);
    let io = |e: std::io::Error| ConnectError::new(format!("could not write the token file: {e}"));
    let accepted = async {
        write_secret(&temporary, &format!("{}\n", token.expose())).map_err(io)?;
        let (api, hosted) = (config.api.clone(), config.hosted);
        retry_wake(
            |attempt_ms| {
                let (api, token) = (api.clone(), token.clone());
                async move {
                    mcp_call(
                        &api,
                        &token,
                        "list_projects",
                        json!({}),
                        if hosted { attempt_ms } else { 5000 },
                    )
                    .await
                }
            },
            &wake(deps, hosted),
        )
        .await
        .map_err(|e| {
            ConnectError::new(format!(
                "the server did not accept the new token ({}); the old token was kept",
                e.message
            ))
        })?;
        std::fs::rename(&temporary, token_file).map_err(io)
    }
    .await;
    if let Err(e) = accepted {
        let _ = std::fs::remove_file(&temporary);
        return Err(e);
    }
    let me = fetch_whoami(mcp_call(&config.api, token, "whoami", json!({}), 5000)).await;
    let expires = me.map(|m| describe_whoami(&m).expires).unwrap_or_default();
    let mut result = connect(options, deps)?;
    if config.token_env != DEFAULT_TOKEN_ENV
        && (deps.env)(&config.token_env).is_some_and(|v| !v.trim().is_empty())
    {
        result.warnings.push(format!(
            "${} is set and shadows the renewed token file; update or unset it",
            config.token_env
        ));
    }
    let tail = if expires.is_empty() {
        String::new()
    } else {
        format!("; expires {expires}")
    };
    result.lines.insert(
        0,
        format!("Renewed: token saved to {shown} (not shown){tail}."),
    );
    Ok(result)
}

pub const GOAL_KEY: &str = "cboard:project-goal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalAction {
    Created,
    Revised,
    Unchanged,
}

impl GoalAction {
    fn word(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Revised => "revised",
            Self::Unchanged => "unchanged",
        }
    }
}

fn base36(mut n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    digits.iter().rev().collect()
}

/// Creates or revises the project's goal: one node (client key `cboard:project-goal`, a `requirement`,
/// or a `question` in a research-only folder without Git; property `cboardGoal`), remembered as
/// `goalNodeId` in .cboard.json. The same text changes nothing; a different text revises the node.
/// A hosted server needs a token with graph:read and graph:contribute; a local one gets no token and is
/// bound to the configured project, whatever its window has open.
pub async fn set_goal(repo: &Path, goal: &str, deps: &ConnectDeps) -> Fail<(GoalAction, String)> {
    let title = goal.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.chars().count() > 300 {
        return Err(ConnectError::new(
            "--goal must be a one-line text of 1 to 300 characters",
        ));
    }
    let config = resolve_config(&*deps.env, repo, true).map_err(config_error)?;
    let hosted = config.hosted;
    let token = read_token(&config, &*deps.env);
    let Some(project_id) = config
        .project_id
        .clone()
        .filter(|_| !hosted || !token.expose().is_empty())
    else {
        return Err(ConnectError::new(if hosted {
            format!(
                "--goal needs a token ({}) and a project in {CONFIG_FILE}",
                token_fix(&config)
            )
        } else {
            format!("--goal needs a project in {CONFIG_FILE}")
        }));
    };
    let send = |name: &'static str, args: Value| {
        let (api, token, project) = (config.api.clone(), token.clone(), project_id.clone());
        async move {
            if hosted {
                mcp_call(&api, &token, name, args, 60_000).await
            } else {
                mcp_call_local(&api, Some(&project), name, args, 60_000).await
            }
        }
    };
    let call = |name: &'static str, args: Value| {
        let sent = send(name, args);
        async move { sent.await.map_err(|e| e.message) }
    };
    // A folder without Git is research-only: its goal is the research question, not a requirement.
    let research_only = !super::super::config::is_git_repo(repo);
    let run = async {
        let mut node: Option<Value> = None;
        if let Some(id) = &config.goal_node_id {
            let args = json!({"project_id": project_id, "node_id": id});
            node = match send("get_graph_node", args).await {
                Ok(found) => found
                    .pointer("/data/node")
                    .filter(|n| !n.is_null())
                    .cloned(),
                // The remembered id is from another project: look the goal up instead.
                Err(e) if e.code.as_deref() == Some("not_found") => None,
                Err(e) => return Err(e.message),
            };
        }
        if node.is_none() {
            let found = call("query_graph", json!({"project_id": project_id, "types": ["requirement", "question"], "limit": 50})).await?;
            node = found
                .pointer("/data/nodes")
                .and_then(Value::as_array)
                .and_then(|nodes| {
                    nodes
                        .iter()
                        .find(|n| n.pointer("/properties/cboardGoal") == Some(&json!(true)))
                })
                .cloned();
        }
        let stamp: String = Sha256::digest(title.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            .chars()
            .take(12)
            .collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let contribution_id = format!("cboard-goal-{stamp}-{}", base36(now));
        let provenance = json!([{"kind": "contribution", "ref": contribution_id}]);
        let mut action = GoalAction::Unchanged;
        let mut node_id = node
            .as_ref()
            .and_then(|n| n["id"].as_str())
            .map(String::from);
        match &node {
            None => {
                let receipt = call(
                    "submit_contribution",
                    json!({"project_id": project_id, "contribution": {
                        "contributionId": contribution_id,
                        "summary": "Set the project goal",
                        "nodes": [{
                            "ref": "goal",
                            "clientKey": GOAL_KEY,
                            "type": if research_only { "question" } else { "requirement" },
                            "title": title,
                            "body": "Project goal, set with `cboard connect --goal`.",
                            "status": if research_only { "open" } else { "req" },
                            "properties": {"cboardGoal": true},
                            "provenance": provenance,
                        }],
                    }}),
                )
                .await?;
                let receipt = receipt.get("data");
                let created = receipt
                    .filter(|r| r["status"] == "applied")
                    .and_then(|r| r.pointer("/nodeIds/0"))
                    .and_then(Value::as_str);
                let Some(created) = created else {
                    return Err("the server returned the goal contribution".to_string());
                };
                action = GoalAction::Created;
                node_id = Some(created.to_string());
            }
            Some(node) if node["title"].as_str() != Some(title.as_str()) => {
                let receipt = call("submit_contribution", json!({"project_id": project_id, "contribution": {
                    "contributionId": contribution_id,
                    "summary": "Revise the project goal",
                    "revisions": [{"nodeId": node["id"], "expectedRevision": node["revision"], "title": title, "provenance": provenance}],
                }})).await?;
                if receipt.pointer("/data/status") != Some(&json!("applied")) {
                    return Err("the server returned the goal revision".to_string());
                }
                action = GoalAction::Revised;
            }
            Some(_) => {}
        }
        let node_id = node_id.unwrap_or_default();
        if config.goal_node_id.as_deref() != Some(node_id.as_str()) {
            let mut file = read_config_file(repo)
                .map_err(|e| e.to_string())?
                .unwrap_or_default();
            file.insert("goalNodeId".into(), json!(node_id));
            std::fs::write(repo.join(CONFIG_FILE), json_text(&file)).map_err(|e| e.to_string())?;
        }
        Ok((action, node_id))
    };
    run.await.map_err(|message: String| {
        let hint = if hosted {
            "; the token needs graph:read and graph:contribute"
        } else {
            ""
        };
        ConnectError::new(format!("could not set the goal ({message}){hint}"))
    })
}

struct Parsed {
    options: ConnectOptions,
    goal: Option<String>,
    repo_arg: Option<String>,
}

/// Node's parseArgs (strict) for the connect flags.
fn parse_args(argv: &[String]) -> Result<Parsed, String> {
    let (mut options, mut goal, mut repo_arg) = (ConnectOptions::default(), None, None);
    let (mut ids, mut names): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let mut args = argv.iter();
    while let Some(arg) = args.next() {
        let Some(flag) = arg.strip_prefix("--").filter(|f| !f.is_empty()) else {
            return Err(if arg.starts_with('-') && arg != "--" {
                format!("Unknown option '{arg}'")
            } else {
                format!(
                    "Unexpected argument '{arg}'. This command does not take positional arguments"
                )
            });
        };
        let (name, inline) = match flag.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (flag, None),
        };
        let flag_of = |on: &mut bool| -> Result<(), String> {
            if inline.is_some() {
                return Err(format!("Option '--{name}' does not take an argument"));
            }
            *on = true;
            Ok(())
        };
        match name {
            "no-hooks" => flag_of(&mut options.no_hooks)?,
            "no-agents" => flag_of(&mut options.no_agents)?,
            "no-skill" => flag_of(&mut options.no_skill)?,
            "no-login" => flag_of(&mut options.no_login)?,
            "renew" => flag_of(&mut options.renew)?,
            "strict" => flag_of(&mut options.strict)?,
            "codex" => flag_of(&mut options.codex)?,
            "project" | "server" | "repo" | "goal" | "client" | "reference" | "name"
            | "remove-reference" => {
                let value = inline
                    .or_else(|| args.next().cloned())
                    .ok_or_else(|| format!("Option '--{name} <value>' argument missing"))?;
                match name {
                    "project" => options.project = Some(value),
                    "server" => options.server = Some(value),
                    "repo" => repo_arg = Some(value),
                    "goal" => goal = Some(value),
                    "client" => options.clients.push(value),
                    "reference" => ids.push(value),
                    "name" => names.push(value),
                    _ => options.remove_references.push(value),
                }
            }
            _ => return Err(format!("Unknown option '--{name}'")),
        }
    }
    if ids.len() != names.len() {
        return Err("each --reference <projectId> needs a matching --name <name>".to_string());
    }
    options.references = ids
        .into_iter()
        .zip(names)
        .map(|(project_id, name)| RefWant {
            name,
            project_id,
            token_file: None,
        })
        .collect();
    let _ = CLIENTS;
    Ok(Parsed {
        options,
        goal,
        repo_arg,
    })
}

/// `cboard connect` with everything injectable; returns the exit code.
pub async fn run_connect_with(
    argv: &[String],
    deps: &ConnectDeps,
    cwd: &Path,
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
) -> i32 {
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        let _ = writeln!(out, "{CONNECT_HELP}");
        return 0;
    }
    let parsed = match parse_args(argv) {
        Ok(p) => p,
        Err(message) => {
            let _ = writeln!(err, "cboard connect: {message}");
            return 2;
        }
    };
    let repo = resolve(&cwd.join(parsed.repo_arg.as_deref().unwrap_or(".")));
    let options = ConnectOptions {
        repo: Some(repo.clone()),
        ..parsed.options
    };
    let run = async {
        let result = connect_with_login(&options, deps).await?;
        for line in &result.lines {
            let _ = writeln!(out, "{line}");
        }
        if let Some(goal) = &parsed.goal {
            let (action, node_id) = set_goal(&repo, goal, deps).await?;
            let _ = writeln!(out, "Goal {}: node {node_id}", action.word());
        }
        Ok::<_, ConnectError>(result)
    };
    match run.await {
        Ok(result) => {
            for warning in &result.warnings {
                let _ = writeln!(err, "cboard connect: warning: {warning}");
            }
            result.code
        }
        Err(e) => {
            let _ = writeln!(err, "cboard connect: {e}");
            e.code
        }
    }
}

/// `cboard connect`: argv excludes the word "connect".
pub async fn run_connect(argv: &[String]) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_default();
    run_connect_with(
        argv,
        &ConnectDeps::process(),
        &cwd,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
    .await
}
