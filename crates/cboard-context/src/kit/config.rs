//! Finds `.cboard.json` and resolves which cboard graph, project and token a repository uses.
//! Port of `scripts/cboard-kit/config.js` (and `scripts/graph-target.js`).
//!
//! `.cboard.json` is tracked and never holds a token. Optional keys: `references`, `goalNodeId`,
//! `releaseBranch`, `statusNodeFile`, `syncCommand`. Environment overrides: CBOARD_GRAPH_URL (a
//! 127.0.0.1/localhost URL selects the local graph), CBOARD_PROJECT_ID, CBOARD_API_PORT, and the
//! token variable named by `tokenEnv` (default CBOARD_PAT).

use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde_json::{Map, Value};

use super::util::{resolve, trimmed};
use crate::api::Token;
pub use crate::config::{ConfigError, DEFAULT_SERVER, DEFAULT_TOKEN_ENV};

pub const CONFIG_FILE: &str = ".cboard.json";
pub const DEFAULT_TOKEN_FILE: &str = ".cboard/token";
pub const LOCAL_TOKEN_FILE: &str = ".local/cboard.pat";
pub const DEFAULT_SYNC_COMMAND: &str = "npx @codyn06/cboard";

/// The environment, injectable: `None` for an unset variable.
pub type Env<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

/// The process environment, for production callers.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// MCP server name a reference name maps to.
pub fn reference_server(name: &str) -> String {
    format!("cboard-ref-{name}")
}

/// Token file a reference name maps to.
pub fn reference_token_file(name: &str) -> String {
    format!(".cboard/ref-{name}.token")
}

/// Old connect versions wrote a checkout path or `cboard-context` here; those no longer work.
pub fn is_stale_sync_command(command: &str) -> bool {
    command.contains("<cboard-checkout>") || command.contains("cboard-context")
}

/// The default command pinned to a kit version, so the printed sync matches the installed kit.
pub fn pin_sync_command(command: &str, version: Option<&str>) -> String {
    match version {
        Some(v) if command == DEFAULT_SYNC_COMMAND && starts_with_semver(v) => {
            format!("{DEFAULT_SYNC_COMMAND}@{v}")
        }
        _ => command.to_string(),
    }
}

fn starts_with_semver(v: &str) -> bool {
    let mut parts = v.splitn(3, '.');
    let digits = |s: Option<&str>, last: bool| {
        s.is_some_and(|s| {
            let n = s.bytes().take_while(u8::is_ascii_digit).count();
            n > 0 && (last || n == s.len())
        })
    };
    digits(parts.next(), false) && digits(parts.next(), false) && digits(parts.next(), true)
}

/// A reference project: read-only access to another project through its own token file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub name: String,
    pub project_id: String,
    pub token_file: PathBuf,
    pub token_file_rel: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KitConfig {
    pub root: PathBuf,
    pub configured: bool,
    pub hosted: bool,
    pub api: String,
    pub project_id: Option<String>,
    pub token_env: String,
    pub token_file: PathBuf,
    pub token_file_rel: String,
    pub release_branch: Option<String>,
    pub goal_node_id: Option<String>,
    pub references: Vec<Reference>,
    pub status_node_file: Option<PathBuf>,
    pub sync_command: String,
}

fn fail<T>(message: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(message.into()))
}

pub fn is_local_host(url: &reqwest::Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
}

/// A local server (http allowed) or an https one; no other scheme may carry a token.
pub fn is_local_or_https(url: &reqwest::Url) -> bool {
    if is_local_host(url) {
        url.scheme() == "http" || url.scheme() == "https"
    } else {
        url.scheme() == "https"
    }
}

fn origin(url: &reqwest::Url) -> String {
    url.origin().ascii_serialization()
}

/// Servers the user trusted outside the repository: the default, CBOARD_TRUSTED_SERVERS, CBOARD_GRAPH_URL.
pub fn is_trusted_server(origin_of: &str, env: Env<'_>) -> bool {
    let mut trusted = vec![
        DEFAULT_SERVER.to_string(),
        env("CBOARD_GRAPH_URL").unwrap_or_default(),
    ];
    trusted.extend(
        env("CBOARD_TRUSTED_SERVERS")
            .unwrap_or_default()
            .split(',')
            .map(String::from),
    );
    trusted.iter().any(|entry| {
        let entry = entry.trim();
        !entry.is_empty() && reqwest::Url::parse(entry).is_ok_and(|u| origin(&u) == origin_of)
    })
}

/// Only CBOARD_* variables may be read as a token, so a config cannot name a secret like AWS_*.
pub fn validate_token_env(name: &str) -> Result<(), ConfigError> {
    let ok = name.strip_prefix("CBOARD_").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    });
    if ok {
        Ok(())
    } else {
        fail(format!(
            "{CONFIG_FILE}: tokenEnv must match /^CBOARD_[A-Z0-9_]+$/ (got \"{name}\")"
        ))
    }
}

/// A path from .cboard.json must be relative and stay inside the repository root. The file is
/// shared across machines, so Windows and POSIX absolute forms and `..` segments with either
/// separator are refused on every platform.
pub fn validate_repo_path(_root: &Path, path: &str, key: &str) -> Result<(), ConfigError> {
    let bytes = path.as_bytes();
    let win_absolute = path.starts_with(['\\', '/'])
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'));
    let escapes = path.split(['\\', '/']).any(|segment| segment == "..");
    let names_root = path
        .split(['\\', '/'])
        .all(|segment| segment.is_empty() || segment == ".");
    let native_rooted = Path::new(path)
        .components()
        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir));
    if win_absolute || escapes || names_root || native_rooted || Path::new(path).is_absolute() {
        return fail(format!(
            "{CONFIG_FILE}: {key} must be a relative path inside the repository (got \"{path}\")"
        ));
    }
    Ok(())
}

/// Nearest directory at or above `start` holding `.cboard.json`, or None.
pub fn find_root(start: &Path) -> Option<PathBuf> {
    let mut dir = resolve(start);
    loop {
        if dir.join(CONFIG_FILE).exists() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// True when `.git` (a directory, or a file in a worktree) exists at or above `start`: a
/// repository, not a research-only folder.
pub fn is_git_repo(start: &Path) -> bool {
    let mut dir = resolve(start);
    loop {
        if dir.join(".git").exists() {
            return true;
        }
        if !dir.pop() {
            return false;
        }
    }
}

/// The repo root for a kit command: from the working directory, else the directory itself.
/// shortcut: the JS also tried the kit script's own location; a compiled binary has none.
pub fn locate_root(cwd: &Path) -> PathBuf {
    find_root(cwd).unwrap_or_else(|| resolve(cwd))
}

/// Raw parsed `.cboard.json` of a repository root, or None when absent.
pub fn read_config_file(root: &Path) -> Result<Option<Map<String, Value>>, ConfigError> {
    let file = root.join(CONFIG_FILE);
    if !file.exists() {
        return Ok(None);
    }
    let parsed: Option<Value> = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    match parsed {
        None => fail(format!("{} is not valid JSON", file.display())),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(_) => fail(format!("{} must be a JSON object", file.display())),
    }
}

fn is_uuid(text: &str) -> bool {
    Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .is_ok_and(|re| re.is_match(text))
}

fn is_reference_name(text: &str) -> bool {
    Regex::new(r"^[a-z0-9][a-z0-9-]{0,30}$").is_ok_and(|re| re.is_match(text))
}

/// Resolves the graph target for a repository. `required`: error when `.cboard.json` is missing.
pub fn resolve_config(env: Env<'_>, root: &Path, required: bool) -> Result<KitConfig, ConfigError> {
    let file = read_config_file(root)?;
    if file.is_none() && required {
        return fail(format!(
            "no {CONFIG_FILE} in {}; run `node <cboard-checkout>/scripts/cboard-connect.js --project <uuid>` in this repository",
            root.display()
        ));
    }
    let get = |key: &str| file.as_ref().and_then(|f| f.get(key));
    // .cboard.json is tracked, so a cloned repository controls it: it must not be able to steer a
    // token to another host or make us read another file. Keep config.rs (resolve_sync) in step.
    let from_env = env("CBOARD_GRAPH_URL")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let configured = from_env
        .clone()
        .or_else(|| trimmed(get("server")))
        .unwrap_or_else(|| DEFAULT_SERVER.to_string());
    let Ok(url) = reqwest::Url::parse(&configured) else {
        return fail(format!("server URL is not valid: {configured}"));
    };
    if !is_local_or_https(&url) {
        return fail("the cboard server must use https");
    }
    let local = is_local_host(&url);
    if !local && from_env.is_none() && !is_trusted_server(&origin(&url), env) {
        let o = origin(&url);
        return fail(format!(
            "{CONFIG_FILE} names the server {o}, which is not the default cboard server; no token is sent there. If you trust it, set CBOARD_TRUSTED_SERVERS={o}"
        ));
    }
    let token_env = trimmed(get("tokenEnv")).unwrap_or_else(|| DEFAULT_TOKEN_ENV.to_string());
    validate_token_env(&token_env)?;
    let configured_token_file =
        trimmed(get("tokenFile")).unwrap_or_else(|| DEFAULT_TOKEN_FILE.to_string());
    validate_repo_path(root, &configured_token_file, "tokenFile")?;
    let token_file_rel = if local {
        LOCAL_TOKEN_FILE.to_string()
    } else {
        configured_token_file
    };
    let status_node_file = trimmed(get("statusNodeFile"));
    let sync_command = trimmed(get("syncCommand"));
    if let Some(path) = &status_node_file {
        validate_repo_path(root, path, "statusNodeFile")?;
    }
    // Reference projects: read-only access to other projects, each with its own token file (never
    // the main token, never $CBOARD_PAT).
    let raw_refs: Vec<Value> = match get("references") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(_) => return fail(format!("{CONFIG_FILE}: references must be an array")),
    };
    let mut references = Vec::new();
    for raw in &raw_refs {
        let name = trimmed(raw.get("name"));
        let project = trimmed(raw.get("projectId"));
        let (Some(name), Some(project)) = (name, project) else {
            return fail(format!(
                "{CONFIG_FILE}: each reference needs a name (lowercase letters, digits, hyphens) and a project UUID"
            ));
        };
        if !is_reference_name(&name) || !is_uuid(&project) {
            return fail(format!(
                "{CONFIG_FILE}: each reference needs a name (lowercase letters, digits, hyphens) and a project UUID"
            ));
        }
        let rel = trimmed(raw.get("tokenFile")).unwrap_or_else(|| reference_token_file(&name));
        validate_repo_path(root, &rel, &format!("references.{name}.tokenFile"))?;
        references.push(Reference {
            token_file: root.join(&rel),
            token_file_rel: rel,
            name,
            project_id: project,
        });
    }
    let api = match env("CBOARD_API_PORT").filter(|p| !p.is_empty()) {
        Some(port) if local => format!("http://127.0.0.1:{port}"),
        _ => origin(&url),
    };
    Ok(KitConfig {
        root: root.to_path_buf(),
        configured: file.is_some(),
        hosted: !local,
        api,
        project_id: env("CBOARD_PROJECT_ID")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .or_else(|| trimmed(get("projectId"))),
        token_env,
        token_file: root.join(&token_file_rel),
        token_file_rel,
        release_branch: trimmed(get("releaseBranch")),
        goal_node_id: trimmed(get("goalNodeId")),
        references,
        status_node_file: status_node_file.map(|p| root.join(p)),
        sync_command: sync_command
            .filter(|c| !is_stale_sync_command(c))
            .unwrap_or_else(|| DEFAULT_SYNC_COMMAND.to_string()),
    })
}

fn read_trimmed(path: &Path) -> String {
    std::fs::read_to_string(path)
        .map(|t| t.trim().to_string())
        .unwrap_or_default()
}

/// The token, in order: a non-default `tokenEnv` variable, the repo token file (when non-empty),
/// then the global CBOARD_PAT. The repo file beats CBOARD_PAT so a user-wide PAT cannot shadow
/// the token of a connected repo. Empty string when there is none.
pub fn read_token(config: &KitConfig, env: Env<'_>) -> Token {
    if config.token_env != DEFAULT_TOKEN_ENV {
        if let Some(custom) = env(&config.token_env)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
        {
            return Token::new(custom);
        }
    }
    let from_file = read_trimmed(&config.token_file);
    if !from_file.is_empty() {
        return Token::new(from_file);
    }
    Token::new(
        env(DEFAULT_TOKEN_ENV)
            .map(|v| v.trim().to_string())
            .unwrap_or_default(),
    )
}

/// A reference's token: its own file only, so a reference can never borrow the main (writable) token.
pub fn read_reference_token(reference: &Reference) -> Token {
    Token::new(read_trimmed(&reference.token_file))
}

/// How to get a token, for messages.
pub fn token_fix(config: &KitConfig) -> String {
    format!(
        "create one in cboard (Agent tokens button in the project header; members choose graph:read, graph:contribute, graph:context; viewers are read-only (graph:read only)) and save it to {} (it takes precedence over ${DEFAULT_TOKEN_ENV}{}",
        config.token_file_rel,
        if config.token_env == DEFAULT_TOKEN_ENV {
            ")".to_string()
        } else {
            format!("; ${} overrides the file)", config.token_env)
        }
    )
}

/// `scripts/graph-target.js`: which graph agents use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphTarget {
    pub hosted: bool,
    pub api: String,
    pub pat_file: PathBuf,
}

pub fn graph_target(env: Env<'_>, root: &Path) -> Result<GraphTarget, ConfigError> {
    let config = resolve_config(env, root, false)?;
    Ok(GraphTarget {
        hosted: config.hosted,
        api: config.api,
        pat_file: config.token_file,
    })
}
