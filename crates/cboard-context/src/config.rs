//! Sync target resolution (CLI > env > .cboard.json > default) and its guards.
//! Port of `packages/code-context/src/cli.ts (options, repoConfig, resolveSync)`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::api::Token;

// Keep equal to the kit's constants (tests/unit/code-context-kit-parity.test.ts checked it in JS).
pub const DEFAULT_SERVER: &str = "http://127.0.0.1:3847";
pub const DEFAULT_TOKEN_ENV: &str = "CBOARD_PAT";

pub type Args = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn fail<T>(message: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(message.into()))
}

/// The process environment, for production callers; tests pass their own map.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Parses `--name value` pairs (flags: project, repo, server, token-env, state).
pub fn options(argv: &[String]) -> Result<Args, ConfigError> {
    let mut result = Args::new();
    for pair in argv.chunks(2) {
        let name = pair[0].strip_prefix("--").unwrap_or(&pair[0]);
        let value = pair.get(1);
        match value {
            Some(value)
                if !name.is_empty()
                    && ["project", "repo", "server", "token-env", "state", "timeout"].contains(&name)
                    && !value.is_empty()
                    && !value.starts_with("--") =>
            {
                result.insert(name.to_string(), value.clone());
            }
            _ => {
                return fail(
                    "Invalid arguments; use [--repo PATH (default: current directory)] [--project UUID --server URL --token-env ENV_NAME --state PATH --timeout SECONDS] (project, server and token come from .cboard.json when omitted)",
                )
            }
        }
    }
    Ok(result)
}

/// Default bound of one sync run against a local server: a first sync of a large repository writes
/// thousands of nodes, and a local server has no request quota to protect.
pub const LOCAL_SYNC_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The overall bound of one sync run: `--timeout SECONDS` (1 to 86400), else 30 minutes for a local
/// server and `RECONCILE_DEADLINE` (10 minutes) for a hosted one. Decided after `resolve_sync`,
/// which is what knows whether the server is local.
pub fn sync_deadline(args: &Args, local: bool) -> Result<Duration, ConfigError> {
    match args.get("timeout") {
        None if local => Ok(LOCAL_SYNC_TIMEOUT),
        None => Ok(crate::api::RECONCILE_DEADLINE),
        Some(text) => match text.trim().parse::<u64>() {
            Ok(secs @ 1..=86_400) => Ok(Duration::from_secs(secs)),
            _ => fail("--timeout must be a whole number of seconds between 1 and 86400"),
        },
    }
}

/// Points a deadline error of `cboard sync` or `cboard docs sync` at `--timeout` (other commands that
/// share the reconcile have no such flag, so the shared message does not name it).
pub fn with_timeout_hint(message: String) -> String {
    if message.starts_with("Reconcile gave up") {
        format!("{message}; or raise --timeout")
    } else {
        message
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoConfig {
    pub server: Option<String>,
    pub project_id: Option<String>,
    pub token_file: Option<String>,
    pub token_env: Option<String>,
}

/// The repository's .cboard.json (written by `cboard connect`), or the default when absent.
/// Unknown fields are ignored.
pub fn repo_config(root: &Path) -> Result<RepoConfig, ConfigError> {
    let file = root.join(".cboard.json");
    if !file.exists() {
        return Ok(RepoConfig::default());
    }
    let parsed: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(|| ConfigError(".cboard.json is not valid JSON".into()))?;
    let Some(object) = parsed.as_object() else {
        return Ok(RepoConfig::default());
    };
    let text = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    Ok(RepoConfig {
        server: text("server"),
        project_id: text("projectId"),
        token_file: text("tokenFile"),
        token_env: text("tokenEnv"),
    })
}

fn is_token_env(name: &str) -> bool {
    name.strip_prefix("CBOARD_").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// The one local/hosted switch shared by `cboard sync`, `cboard check` and `cboard graph`: a local
/// server is addressed over loopback and needs no token (it is the desktop app or `cboard serve`).
pub fn is_local_host(url: &reqwest::Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
}

/// A path from .cboard.json must be relative and stay inside the repository. Windows and POSIX
/// absolute forms and `..` segments with either separator are refused on every platform.
fn inside_repo(root: &Path, path: &str, key: &str) -> Result<PathBuf, ConfigError> {
    let bytes = path.as_bytes();
    let windows_rooted = path.starts_with(['\\', '/'])
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':');
    let escapes = path.split(['\\', '/']).any(|segment| segment == "..");
    let names_root = path
        .split(['\\', '/'])
        .all(|segment| segment.is_empty() || segment == ".");
    if windows_rooted || escapes || names_root || Path::new(path).is_absolute() {
        return fail(format!(
            ".cboard.json: {key} must be a relative path inside the repository"
        ));
    }
    Ok(root.join(path))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub project: String,
    pub token: Token,
    pub server: String,
    /// A local (tokenless) server: see [`is_local_host`].
    pub local: bool,
}

/// Which server, project and token a sync uses. Explicit flags win over the environment, which
/// wins over .cboard.json. .cboard.json is tracked, so a cloned repository must not be able to
/// steer a token elsewhere: tokenEnv must be CBOARD_*, tokenFile must stay inside the repository, a
/// non-default server named only by the file needs CBOARD_TRUSTED_SERVERS, non-local servers
/// must be https, and a local server receives no token at all (it is tokenless). The token is never logged.
pub fn resolve_sync(
    args: &Args,
    root: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Resolved, ConfigError> {
    let config = repo_config(root)?;
    let Some(project) = args
        .get("project")
        .cloned()
        .or_else(|| env("CBOARD_PROJECT_ID"))
        .or(config.project_id.clone())
    else {
        return fail("--project is required (or run `cboard connect` so .cboard.json names it)");
    };
    if project.is_empty() {
        return fail("--project is required (or run `cboard connect` so .cboard.json names it)");
    }
    let trusted = args
        .get("server")
        .cloned()
        .or_else(|| env("CBOARD_GRAPH_URL").map(|v| v.trim().to_string()));
    let configured = trusted
        .clone()
        .or(config.server.clone())
        .unwrap_or_else(|| DEFAULT_SERVER.to_string());
    let Ok(url) = reqwest::Url::parse(&configured) else {
        return fail(format!("server URL is not valid: {configured}"));
    };
    let local = is_local_host(&url);
    if !local && url.scheme() != "https" {
        return fail("the cboard server must use https");
    }
    if local && url.scheme() != "http" && url.scheme() != "https" {
        return fail("the cboard server must use http or https");
    }
    if !local && trusted.as_deref().is_none_or(str::is_empty) {
        let origin = url.origin().ascii_serialization();
        let extra = env("CBOARD_TRUSTED_SERVERS").unwrap_or_default();
        let known = std::iter::once(DEFAULT_SERVER.to_string())
            .chain(extra.split(',').map(String::from))
            .filter_map(|entry| reqwest::Url::parse(entry.trim()).ok())
            .map(|u| u.origin().ascii_serialization())
            .any(|o| o == origin);
        if !known {
            return fail(format!(
                ".cboard.json names the server {origin}, which is not the default cboard server; no token is sent there. If you trust it, set CBOARD_TRUSTED_SERVERS={origin}"
            ));
        }
    }
    // The local server is tokenless (MCP writes, session-cookie reads): no token is read at all, so
    // a stale .local/cboard.pat or a bad tokenFile cannot break a local sync.
    if local {
        return Ok(Resolved {
            project,
            token: Token::new(String::new()),
            server: configured,
            local: true,
        });
    }
    let token_env = args
        .get("token-env")
        .cloned()
        .or(config.token_env.clone())
        .unwrap_or_else(|| DEFAULT_TOKEN_ENV.to_string());
    if !args.contains_key("token-env") && !is_token_env(&token_env) {
        return fail(".cboard.json: tokenEnv must match /^CBOARD_[A-Z0-9_]+$/");
    }
    let configured_file = config
        .token_file
        .clone()
        .unwrap_or_else(|| ".cboard/token".into());
    inside_repo(root, &configured_file, "tokenFile")?;
    let file_name = configured_file.as_str();
    let env_token = |name: &str| env(name).map(|v| v.trim().to_string()).unwrap_or_default();
    // Same order as readToken in the kit (#91): a non-default tokenEnv variable, the repo token
    // file, then CBOARD_PAT. --token-env reads only its variable.
    let mut token = String::new();
    if args.contains_key("token-env") {
        token = env_token(&token_env);
    } else {
        if token_env != DEFAULT_TOKEN_ENV {
            token = env_token(&token_env);
        }
        let file = inside_repo(root, file_name, "tokenFile")?;
        if token.is_empty() && file.exists() {
            token = std::fs::read_to_string(&file)
                .map_err(|e| ConfigError(format!("cannot read {file_name}: {e}")))?
                .trim()
                .to_string();
        }
        if token.is_empty() {
            token = env_token(DEFAULT_TOKEN_ENV);
        }
    }
    if token.is_empty() {
        return fail(format!(
            "PAT is empty: set {token_env} or save it to {file_name} (requires graph:read and graph:context)"
        ));
    }
    Ok(Resolved {
        project,
        token: Token::new(token),
        server: configured,
        local: false,
    })
}
