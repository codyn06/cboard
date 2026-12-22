//! `cboard init` (per repository): binds the repository to a local cboard project by writing
//! `.cboard.json` and ignoring the `.cboard/` caches. It writes nothing else: the MCP server,
//! skill and session hook are global (`cboard setup`). Finding or creating the project is the
//! CLI's job (it owns the database); this module holds the repository side.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Map, Value};

use super::config::{find_root, is_uuid, read_config_file, CONFIG_FILE};
use super::drift::CACHE_FILE;
use super::mcp::http_client;
use super::util::{resolve, trimmed};

const KIT_DIR: &str = ".cboard";
/// Where a fresh init points: the same port the desktop app prefers.
pub const DEFAULT_LOCAL_SERVER: &str = crate::config::DEFAULT_SERVER;

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = command.output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// True when `server` is an http(s) URL of this machine (a loopback host).
pub fn is_local_server(server: &str) -> bool {
    reqwest::Url::parse(server).is_ok_and(|u| {
        super::config::is_local_host(&u) && (u.scheme() == "http" || u.scheme() == "https")
    })
}

/// The directory init binds: the one holding `.cboard.json` when there is one at or above `cwd`,
/// else the enclosing Git repository's root, else `cwd`.
pub fn repo_root(cwd: &Path) -> PathBuf {
    if let Some(root) = find_root(cwd) {
        return root;
    }
    let mut dir = resolve(cwd);
    loop {
        if dir.join(".git").exists() {
            return dir;
        }
        if !dir.pop() {
            return resolve(cwd);
        }
    }
}

/// The project a repository is already bound to, when `.cboard.json` names a valid one.
pub fn existing_binding(root: &Path) -> Option<(String, String)> {
    let config = read_config_file(root).ok().flatten()?;
    let project = trimmed(config.get("projectId")).filter(|p| is_uuid(p))?;
    let server = trimmed(config.get("server")).unwrap_or_else(|| DEFAULT_LOCAL_SERVER.into());
    Some((project.to_ascii_lowercase(), server))
}

/// `https://github.com/o/cboard.git`, `git@github.com:o/cboard.git`, `/srv/git/cboard/` -> `cboard`.
pub fn repo_name_from_remote(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches(['/', '\\']);
    let last = url.rsplit(['/', '\\', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last).trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The project title init looks for: the `origin` remote's repository name, else the folder name.
pub fn infer_title(root: &Path) -> String {
    git(root, &["remote", "get-url", "origin"])
        .and_then(|url| repo_name_from_remote(&url))
        .or_else(|| {
            root.file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "project".into())
}

/// A stable identity for clones without an origin remote: the (sorted-first) root commit.
fn root_commit(root: &Path) -> Option<String> {
    let out = git(root, &["rev-list", "--max-parents=0", "HEAD"])?;
    let mut roots: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
    roots.sort_unstable();
    roots.first().map(|s| s.to_string())
}

/// Appends `rel` to `.gitignore` unless a line already lists it.
fn ignore_line(root: &Path, rel: &str) -> std::io::Result<bool> {
    let file = root.join(".gitignore");
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    if text
        .lines()
        .any(|l| l.trim() == rel || l.trim() == format!("/{rel}"))
    {
        return Ok(false);
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let base = if text.is_empty() || text.ends_with('\n') {
        text
    } else {
        format!("{text}{eol}")
    };
    std::fs::write(&file, format!("{base}{rel}{eol}"))?;
    Ok(true)
}

/// The result of binding a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    pub config_file: PathBuf,
    pub ignored: Vec<String>,
}

/// Writes `.cboard.json` (`server`, `projectId`, `repoId`; other keys of an existing file are
/// kept) and ignores the `.cboard/` caches. Nothing else is created.
pub fn bind_repository(root: &Path, server: &str, project_id: &str) -> Result<Bound, String> {
    let file = root.join(CONFIG_FILE);
    let mut config: Map<String, Value> = read_config_file(root)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    config.insert("server".into(), json!(server));
    config.insert("projectId".into(), json!(project_id.to_ascii_lowercase()));
    if !config.get("repoId").is_some_and(Value::is_string) {
        if let Some(id) = root_commit(root) {
            config.insert("repoId".into(), json!(id));
        }
    }
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?
    );
    std::fs::write(&file, text).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    let mut ignored = Vec::new();
    for rel in [
        format!("{KIT_DIR}/brief-cache.json"),
        format!("{KIT_DIR}/{CACHE_FILE}"),
    ] {
        let tracked_or_listed = git(root, &["check-ignore", "-q", "--", &rel]).is_some();
        if !tracked_or_listed
            && ignore_line(root, &rel).map_err(|e| format!("cannot write .gitignore: {e}"))?
        {
            ignored.push(rel);
        }
    }
    Ok(Bound {
        config_file: file,
        ignored,
    })
}

const SYNC_HOOK_BEGIN: &str = "# cboard:begin sync-hook";
const SYNC_HOOK_END: &str = "# cboard:end sync-hook";
const SYNC_HOOK_BLOCK: &str = "# cboard:begin sync-hook\nif command -v cboard >/dev/null 2>&1; then\n  (cboard sync </dev/null >/dev/null 2>&1 &) || true\nfi\n# cboard:end sync-hook";

/// Result of installing or updating the background `post-commit` sync hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncHook {
    pub path: PathBuf,
    pub changed: bool,
}

/// Idempotently creates or appends a marked detached-background `cboard sync` block in the
/// repository's `post-commit` hook (resolved via `git rev-parse --git-path hooks/post-commit` so
/// linked git worktrees work). Always writes UTF-8 without BOM and LF line endings.
pub fn install_sync_hook(root: &Path) -> Result<SyncHook, String> {
    let raw_path = git(root, &["rev-parse", "--git-path", "hooks/post-commit"])
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "{} is not a git repository (cannot install post-commit hook)",
                root.display()
            )
        })?;
    let p = PathBuf::from(raw_path);
    let path = if p.is_absolute() { p } else { root.join(p) };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let next = match existing.as_deref() {
        None => format!("#!/bin/sh\n{SYNC_HOOK_BLOCK}\n"),
        Some(text) => {
            let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
            let normalized = clean.replace("\r\n", "\n");
            if normalized.trim().is_empty() {
                format!("#!/bin/sh\n{SYNC_HOOK_BLOCK}\n")
            } else if let (Some(start), Some(end_rel)) = (
                normalized.find(SYNC_HOOK_BEGIN),
                normalized.find(SYNC_HOOK_END),
            ) {
                if end_rel >= start {
                    let end = end_rel + SYNC_HOOK_END.len();
                    format!(
                        "{}{SYNC_HOOK_BLOCK}{}",
                        &normalized[..start],
                        &normalized[end..]
                    )
                } else {
                    append_hook_block(&normalized)
                }
            } else {
                append_hook_block(&normalized)
            }
        }
    };
    let content_changed = existing.as_deref() != Some(next.as_str());
    if content_changed {
        std::fs::write(&path, next.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    let perm_changed = ensure_executable(&path)?;
    Ok(SyncHook {
        path,
        changed: content_changed || perm_changed,
    })
}

fn append_hook_block(normalized: &str) -> String {
    let mut out = String::new();
    if !normalized.starts_with("#!") {
        out.push_str("#!/bin/sh\n");
    }
    out.push_str(normalized);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(SYNC_HOOK_BLOCK);
    out.push('\n');
    out
}

#[cfg(unix)]
fn ensure_executable(path: &Path) -> Result<bool, String> {
    use std::os::unix::fs::PermissionsExt;
    let meta =
        std::fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
    let mode = meta.permissions().mode();
    let wanted = mode | 0o755;
    if wanted == mode {
        return Ok(false);
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(wanted))
        .map_err(|e| format!("cannot chmod {}: {e}", path.display()))?;
    Ok(true)
}

#[cfg(not(unix))]
fn ensure_executable(_path: &Path) -> Result<bool, String> {
    Ok(false)
}

/// Creates a project on a running local server (`POST /v1/projects`, as the window would) and
/// returns its id. The server must be local: it mints the one local user's session on request.
pub async fn create_project_http(server: &str, title: &str) -> Result<String, String> {
    let client = http_client();
    let fail = |what: &str| format!("{server}: {what}");
    let session = client
        .get(format!("{server}/v1/session"))
        .send()
        .await
        .map_err(|_| fail("no answer"))?;
    let cookie = session
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|c| c.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let body: Value = session.json().await.map_err(|_| fail("no session"))?;
    let csrf = body["csrf_token"].as_str().unwrap_or_default().to_string();
    let origin = reqwest::Url::parse(server)
        .map_err(|e| e.to_string())?
        .origin()
        .ascii_serialization();
    let res = client
        .post(format!("{server}/v1/projects"))
        .header(reqwest::header::COOKIE, cookie)
        .header("x-cboard-csrf", csrf)
        .header(reqwest::header::ORIGIN, origin)
        .json(&json!({"title": title, "visibility": "private"}))
        .send()
        .await
        .map_err(|_| fail("no answer"))?;
    let status = res.status();
    let created: Value = res.json().await.unwrap_or_default();
    match (status.is_success(), created["id"].as_str()) {
        (true, Some(id)) => Ok(id.to_ascii_lowercase()),
        _ => Err(fail(&format!(
            "could not create the project ({status}): {}",
            created["error"]["message"]
                .as_str()
                .unwrap_or("no reason given")
        ))),
    }
}
