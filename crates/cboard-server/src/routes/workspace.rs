//! Repo-backed Workspace Docs (#312): a project bound to a local repository root lists, reads and
//! edits the Markdown under `docs/` (Workspace Docs) and `.cboard/runs/` (Active Runs).
//!
//! Every path is confined twice: syntactically (relative, `/`-separated, lowercase section prefix,
//! `.md`, no Windows device names or stream syntax) and on disk (no symlink or junction on the way,
//! and the canonical file lies under the canonical section folder). Rebinding the root is allowed
//! from a loopback peer only, so a LAN client can edit the bound docs but never repoint the server.

use super::{scene::scene_error, str_field, uuid_segment};
use crate::{
    app::{blocking, AppState, Call, Reply},
    errors::{map_access, ApiError, ApiResult},
};
use cboard_core::{
    policy::{Action, Role, Surface},
    repo_path::{self, Section},
};
use cboard_storage::{
    access::{self, member_role, Principal},
    workspaces, DbError,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Largest file the API reads or writes (decoded UTF-8 text for a write).
pub(crate) const FILE_MAX: u64 = 1024 * 1024;
/// A write body: JSON escaping can grow the text up to six times (`\u0000`).
const PUT_BODY_MAX: usize = 7 * 1024 * 1024;
/// Entries one listing returns at most (then `truncated` is true).
pub(crate) const LIST_MAX: usize = 5000;
/// Bytes read from each listed file to find its title.
const TITLE_SCAN: u64 = 4096;
/// Titles remembered at most, over all projects.
const TITLES_MAX: usize = 20_000;
/// A file changed more recently than this is not remembered: clocks of files are coarse.
const SETTLED: Duration = Duration::from_secs(2);
/// Folder levels below a section folder that the listing descends.
const MAX_DEPTH: usize = 32;
/// `.md` paths collected before the walk stops; below it, sort-then-cap is exact.
const SCAN_MAX: usize = 50_000;

/// Serializes the server's own file writes (writes are rare; one lock is enough).
static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn bad_path(message: impl Into<String>) -> ApiError {
    ApiError::new(400, "BAD_PATH", message)
}

fn unbound() -> ApiError {
    ApiError::new(
        409,
        "WORKSPACE_UNBOUND",
        "no workspace root is bound to this project",
    )
}

fn missing_root() -> ApiError {
    ApiError::new(
        409,
        "WORKSPACE_MISSING",
        "the bound workspace root no longer exists",
    )
}

fn too_large() -> ApiError {
    ApiError::new(
        413,
        "FILE_TOO_LARGE",
        format!("file exceeds {FILE_MAX} bytes"),
    )
}

fn write_blocked() -> ApiError {
    ApiError::new(423, "WRITE_BLOCKED", "the file is read-only or in use")
}

fn file_not_found() -> ApiError {
    ApiError::not_found("no such file")
}

/// Lowercase hex SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Loopback by address, including IPv4-mapped IPv6 (`::ffff:127.0.0.1`).
pub(crate) fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_loopback(),
        IpAddr::V6(v) => v.is_loopback() || v.to_ipv4_mapped().is_some_and(|m| m.is_loopback()),
    }
}

/// A path for people: without the `\\?\` prefix `canonicalize` adds on Windows.
pub(crate) fn display_root(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        s.into_owned()
    }
}

/// A root must be an absolute, existing directory of a git checkout (`.git` folder or worktree
/// file). Returns the canonical path, which must be valid UTF-8 to be stored.
pub fn validate_root(raw: &Path) -> Result<String, String> {
    if !raw.is_absolute() {
        return Err("workspace root must be an absolute path".into());
    }
    let canon = fs::canonicalize(raw).map_err(|_| "workspace root does not exist".to_owned())?;
    if !canon.is_dir() {
        return Err("workspace root is not a directory".into());
    }
    if fs::symlink_metadata(canon.join(".git")).is_err() {
        return Err("workspace root is not a git checkout (no .git)".into());
    }
    canon
        .into_os_string()
        .into_string()
        .map_err(|_| "workspace root is not valid UTF-8".into())
}

/// Checks one request path ([`repo_path::parse`]) and splits it into its section and the segments
/// under the section.
fn parse_rel(path: &str) -> ApiResult<(Section, Vec<&str>)> {
    repo_path::parse(path).map_err(bad_path)
}

fn is_link(md: &fs::Metadata) -> bool {
    // On Windows std reports name-surrogate reparse points (symlinks and junctions) as symlinks,
    // not cloud-file placeholders (OneDrive), so a repository under OneDrive still works.
    md.file_type().is_symlink()
}

/// The canonical bound root of `project` (409 when unbound or gone).
fn bound_root(st: &AppState, project: &str) -> ApiResult<PathBuf> {
    let root = st
        .read(|conn| Ok(workspaces::get_root(conn, project)?))?
        .ok_or_else(unbound)?;
    let canon = fs::canonicalize(&root).map_err(|_| missing_root())?;
    if !canon.is_dir() {
        return Err(missing_root());
    }
    Ok(canon)
}

/// The section folder under `root`, or `None` when it is missing or any of its folders is a link.
fn section_dir(root: &Path, section: Section) -> Option<PathBuf> {
    let mut dir = root.to_path_buf();
    for seg in section.segments() {
        dir.push(seg);
        let md = fs::symlink_metadata(&dir).ok()?;
        if is_link(&md) || !md.is_dir() {
            return None;
        }
    }
    Some(dir)
}

/// Resolves a checked request path to an existing regular file inside its section: no component
/// may be a link, and the canonical file must lie under the canonical section folder.
fn resolve(root: &Path, path: &str) -> ApiResult<PathBuf> {
    let (section, rest) = parse_rel(path)?;
    let mut cur = root.to_path_buf();
    let all = section
        .segments()
        .iter()
        .copied()
        .chain(rest.iter().copied());
    for seg in all {
        cur.push(seg);
        let md = match fs::symlink_metadata(&cur) {
            Ok(md) => md,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(file_not_found()),
            Err(e) => return Err(ApiError::internal(e)),
        };
        if is_link(&md) {
            return Err(bad_path("path crosses a symbolic link or junction"));
        }
    }
    if !fs::symlink_metadata(&cur).is_ok_and(|m| m.is_file()) {
        return Err(file_not_found());
    }
    let canon = fs::canonicalize(&cur).map_err(|_| file_not_found())?;
    let mut base = root.to_path_buf();
    base.extend(section.segments());
    let base = fs::canonicalize(&base).map_err(|_| file_not_found())?;
    if !canon.starts_with(&base) {
        return Err(bad_path("path escapes its section"));
    }
    Ok(canon)
}

/// The ink key of a resolved file: the section prefix, then the canonical file's segments below
/// the canonical section folder. `canonicalize` reports the on-disk name of every component, so
/// casing variants of one file on a case-insensitive filesystem map to one key.
fn canonical_key(root: &Path, section: Section, file: &Path) -> ApiResult<String> {
    let mut base = root.to_path_buf();
    base.extend(section.segments());
    let base = fs::canonicalize(&base).map_err(|_| file_not_found())?;
    let rel = file
        .strip_prefix(&base)
        .map_err(|_| bad_path("path escapes its section"))?;
    let segs = rel
        .components()
        .map(|c| c.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| bad_path("path is not valid UTF-8 on disk"))?;
    let key = format!("{}{}", section.prefix(), segs.join("/"));
    // The on-disk name must itself be a servable path (it differs from the request only in case).
    parse_rel(&key)?;
    Ok(key)
}

fn query_path(call: &Call) -> ApiResult<String> {
    let mut path = None;
    for (k, v) in form_urlencoded::parse(call.query.as_deref().unwrap_or("").as_bytes()) {
        match k.as_ref() {
            "path" if path.is_none() => path = Some(v.into_owned()),
            "path" => {}
            other => {
                return Err(ApiError::bad_request(format!(
                    "unknown query parameter {other}"
                )))
            }
        }
    }
    path.ok_or_else(|| bad_path("path is required"))
}

/// Read access (membership) or write access (writer on the human surface, not archived).
fn authorize(st: &AppState, actor: &str, project: &str, write: bool) -> ApiResult<()> {
    let principal = Principal::Human {
        id: actor.to_owned(),
    };
    st.read(|conn| {
        let (action, surface) = if write {
            (Action::JournalWrite, Some(Surface::Human))
        } else {
            (Action::JournalRead, None)
        };
        access::authorize(conn, st.now(), &principal, project, action, surface)
            .map(|_| ())
            .map_err(map_access)
    })
}

/// `GET /v1/projects/:p/workspace`: the bound root for display, or null.
pub async fn get_root(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let actor = call.actor();
    let root = blocking(&call.st, move |st| {
        authorize(st, &actor, &project, false)?;
        st.read(|conn| Ok(workspaces::get_root(conn, &project)?))
    })
    .await?;
    Ok(Reply::ok(
        json!({ "root": root.map(|r| display_root(Path::new(&r))) }),
    ))
}

/// `PUT /v1/projects/:p/workspace` `{root}`: owner only, from a loopback peer only.
pub async fn set_root(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    // Fails closed: a request whose peer is unknown is treated as remote.
    if !call.peer.is_some_and(|p: SocketAddr| is_loopback(p.ip())) {
        return Err(ApiError::new(
            403,
            "LOOPBACK_ONLY",
            "the workspace root can only be changed from this computer",
        ));
    }
    let body = call.json_body(super::SMALL_BODY).await?;
    let raw = str_field(&body, "root").to_owned();
    if raw.trim().is_empty() {
        return Err(ApiError::bad_request("root is required"));
    }
    let actor = call.actor();
    let root = blocking(&call.st, move |st| {
        authorize(st, &actor, &project, true)?;
        let owner =
            st.read(|conn| Ok(member_role(conn, &project, &actor)? == Some(Role::Owner)))?;
        if !owner {
            return Err(ApiError::new(
                403,
                "FORBIDDEN",
                "only the owner can bind a workspace",
            ));
        }
        let canon = validate_root(Path::new(&raw)).map_err(ApiError::bad_request)?;
        st.db.write(|conn| {
            workspaces::set_root(conn, &project, &canon, st.now()).map_err(DbError::from)
        })?;
        Ok(canon)
    })
    .await?;
    Ok(Reply::ok(json!({ "root": display_root(Path::new(&root)) })))
}

/// `DELETE /v1/projects/:p/workspace`: unbinds the workspace root (owner + loopback only).
pub async fn clear_root(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    // Fails closed: a request whose peer is unknown is treated as remote.
    if !call.peer.is_some_and(|p: SocketAddr| is_loopback(p.ip())) {
        return Err(ApiError::new(
            403,
            "LOOPBACK_ONLY",
            "the workspace root can only be changed from this computer",
        ));
    }
    let actor = call.actor();
    blocking(&call.st, move |st| {
        authorize(st, &actor, &project, true)?;
        let owner =
            st.read(|conn| Ok(member_role(conn, &project, &actor)? == Some(Role::Owner)))?;
        if !owner {
            return Err(ApiError::new(
                403,
                "FORBIDDEN",
                "only the owner can unbind a workspace",
            ));
        }
        st.db
            .write(|conn| workspaces::clear_root(conn, &project).map_err(DbError::from))?;
        Ok(())
    })
    .await?;
    Ok(Reply::ok(json!({ "root": Value::Null })))
}

/// Titles of listed files, so that a listing opens only the files that changed.
#[derive(Default)]
pub(crate) struct Titles {
    /// By file path. The lock is never held while a file is read.
    known: Mutex<HashMap<PathBuf, Title>>,
    /// Files opened so far.
    opened: AtomicU64,
}

/// A title, and the size and change time of the file it was read from.
struct Title {
    len: u64,
    modified: SystemTime,
    title: String,
}

impl Titles {
    /// The title of `file`, whose metadata is `md`.
    /// INV: a file with the same path, size and change time is not opened again, unless it changed
    /// so shortly before it was read that a second change could carry the same time.
    pub(crate) fn of(&self, file: &Path, md: &fs::Metadata) -> String {
        let len = md.len();
        let modified = md.modified().ok();
        if let Some(known) = self.known().get(file) {
            if known.len == len && Some(known.modified) == modified {
                return known.title.clone();
            }
        }
        // Judged before the read: a change made during or after it then has a later time.
        let settled = modified.filter(|m| {
            SystemTime::now()
                .duration_since(*m)
                .is_ok_and(|age| age >= SETTLED)
        });
        self.opened.fetch_add(1, Ordering::Relaxed);
        let read = title_of(file);
        // A failed read is tried again next time.
        let remember = settled.filter(|_| read.is_ok());
        let title = read.unwrap_or_else(|_| file_name(file));
        let mut known = self.known();
        match remember {
            Some(modified) => {
                if known.len() >= TITLES_MAX && !known.contains_key(file) {
                    // shortcut: start over when full; evict by last use if that is ever felt.
                    known.clear();
                }
                let entry = Title {
                    len,
                    modified,
                    title: title.clone(),
                };
                known.insert(file.to_path_buf(), entry);
            }
            None => {
                known.remove(file);
            }
        }
        title
    }

    /// Forgets the files under `root` that are not in `listed`.
    fn keep(&self, root: &Path, listed: &HashSet<PathBuf>) {
        self.known()
            .retain(|file, _| !file.starts_with(root) || listed.contains(file));
    }

    fn known(&self) -> MutexGuard<'_, HashMap<PathBuf, Title>> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub(crate) fn opened(&self) -> u64 {
        self.opened.load(Ordering::Relaxed)
    }
}

fn file_name(file: &Path) -> String {
    file.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The first `# ` heading within the first bytes of a file, else the file name.
fn title_of(file: &Path) -> io::Result<String> {
    let mut head = Vec::new();
    fs::File::open(file)?
        .take(TITLE_SCAN)
        .read_to_end(&mut head)?;
    let text = String::from_utf8_lossy(&head);
    Ok(text
        .trim_start_matches('\u{feff}')
        .lines()
        .find_map(|l| l.strip_prefix("# ").map(str::trim))
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| file_name(file)))
}

/// Every `.md` file under a section folder, as request paths. Links are never followed,
/// unreadable folders or entries are skipped, folders deeper than `max_depth` are not entered, and
/// the walk stops once `out` holds `scan_max` paths. Returns whether it stopped early.
fn walk(
    dir: &Path,
    prefix: &str,
    max_depth: usize,
    scan_max: usize,
    out: &mut Vec<String>,
) -> bool {
    // An explicit stack: a deep tree cannot overflow the blocking thread's stack.
    let mut stack = vec![(dir.to_path_buf(), prefix.to_owned(), 0usize)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let rel = format!("{prefix}{name}");
            if ft.is_dir() {
                if depth < max_depth {
                    stack.push((entry.path(), format!("{rel}/"), depth + 1));
                }
            } else if ft.is_file() && parse_rel(&rel).is_ok() {
                if out.len() >= scan_max {
                    return true;
                }
                out.push(rel);
            }
        }
    }
    false
}

/// `GET /v1/projects/:p/workspace/docs`: Workspace Docs and Active Runs, sorted, capped.
pub async fn list(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let actor = call.actor();
    let body = blocking(&call.st, move |st| {
        authorize(st, &actor, &project, false)?;
        let root = bound_root(st, &project)?;
        let mut paths: Vec<(Section, String)> = Vec::new();
        let mut stopped = false;
        for section in [Section::Docs, Section::Runs] {
            if let Some(dir) = section_dir(&root, section) {
                let mut found = Vec::new();
                let budget = SCAN_MAX - paths.len();
                stopped |= walk(&dir, section.prefix(), MAX_DEPTH, budget, &mut found);
                paths.extend(found.into_iter().map(|p| (section, p)));
            }
        }
        // Sort and cap before any per-file read, so a truncated listing is deterministic (exact
        // below SCAN_MAX; past it, which paths were scanned depends on directory order).
        paths.sort();
        let truncated = stopped || paths.len() > LIST_MAX;
        paths.truncate(LIST_MAX);
        let mut listed = HashSet::with_capacity(paths.len());
        let entries: Vec<Value> = paths
            .into_iter()
            .filter_map(|(section, path)| {
                let file = root.join(&path);
                let md = fs::symlink_metadata(&file).ok()?;
                let mtime_ms = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_millis() as u64);
                let title = st.titles.of(&file, &md);
                listed.insert(file);
                Some(json!({
                    "section": section.name(),
                    "path": path,
                    "title": title,
                    "size": md.len(),
                    "mtimeMs": mtime_ms,
                }))
            })
            .collect();
        st.titles.keep(&root, &listed);
        Ok(json!({ "entries": entries, "truncated": truncated }))
    })
    .await?;
    Ok(Reply::ok(body))
}

/// `GET /v1/projects/:p/workspace/file?path=`: `{path, text, sha256}` (hash over the raw bytes).
pub async fn read_file(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let path = query_path(call)?;
    let actor = call.actor();
    let body = blocking(&call.st, move |st| {
        authorize(st, &actor, &project, false)?;
        let root = bound_root(st, &project)?;
        let file = resolve(&root, &path)?;
        let len = fs::metadata(&file).map_err(|_| file_not_found())?.len();
        if len > FILE_MAX {
            return Err(too_large());
        }
        let bytes = fs::read(&file).map_err(|e| read_error(&e))?;
        if bytes.len() as u64 > FILE_MAX {
            return Err(too_large());
        }
        let sha256 = sha256_hex(&bytes);
        let text = String::from_utf8(bytes)
            .map_err(|_| ApiError::new(422, "NOT_UTF8", "the file is not valid UTF-8"))?;
        Ok(json!({ "path": path, "text": text, "sha256": sha256 }))
    })
    .await?;
    Ok(Reply::ok(body))
}

/// A failed read on the read path: never 423, which means a blocked write.
fn read_error(e: &io::Error) -> ApiError {
    match e.kind() {
        io::ErrorKind::NotFound => file_not_found(),
        io::ErrorKind::PermissionDenied => {
            ApiError::new(403, "READ_DENIED", "the file cannot be read")
        }
        _ => ApiError::internal(e),
    }
}

/// A failed step on the write path.
fn io_error(e: &io::Error) -> ApiError {
    // ERROR_SHARING_VIOLATION (32) and ERROR_LOCK_VIOLATION (33): another program holds the file.
    match (e.kind(), e.raw_os_error()) {
        (io::ErrorKind::NotFound, _) => file_not_found(),
        (io::ErrorKind::PermissionDenied, _) => write_blocked(),
        (_, Some(32 | 33)) if cfg!(windows) => write_blocked(),
        _ => ApiError::internal(e),
    }
}

/// Writes `text` next to `file` in a temp file and renames it into place; the temp file never
/// survives an error.
fn replace_file(file: &Path, text: &str, tmp_tag: &str) -> ApiResult<()> {
    let dir = file.parent().ok_or_else(file_not_found)?;
    // Short and never ending in .md: a long doc name cannot overflow it, and a leftover is not
    // listed as a doc.
    let tmp = dir.join(format!(".cboard-tmp-{tmp_tag}"));
    let written = (|| -> io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, file)
    })();
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(io_error(&e));
    }
    Ok(())
}

/// `PUT /v1/projects/:p/workspace/file` `{path, text, baseSha256}`: edits an existing file when its
/// bytes still hash to `baseSha256`; otherwise 409 `STALE_BASE` with the current hash.
pub async fn write_file(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let body = call.json_body(PUT_BODY_MAX).await?;
    let path = str_field(&body, "path").to_owned();
    let Some(text) = body.get("text").and_then(Value::as_str).map(str::to_owned) else {
        return Err(ApiError::bad_request("text must be a string"));
    };
    let base = str_field(&body, "baseSha256").to_ascii_lowercase();
    if base.len() != 64 || !base.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::bad_request(
            "baseSha256 must be a SHA-256 hex digest",
        ));
    }
    if text.len() as u64 > FILE_MAX {
        return Err(too_large());
    }
    let actor = call.actor();
    let tmp_tag = call.st.ids.new_id().to_string();
    let outcome = blocking(&call.st, move |st| {
        authorize(st, &actor, &project, true)?;
        let root = bound_root(st, &project)?;
        let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let file = resolve(&root, &path)?;
        let md = fs::metadata(&file).map_err(|e| io_error(&e))?;
        if md.len() > FILE_MAX {
            return Err(too_large());
        }
        if md.permissions().readonly() {
            return Err(write_blocked());
        }
        let current = sha256_hex(&fs::read(&file).map_err(|e| io_error(&e))?);
        if current != base {
            return Ok(Err(current));
        }
        replace_file(&file, &text, &tmp_tag)?;
        Ok(Ok((path, sha256_hex(text.as_bytes()))))
    })
    .await?;
    match outcome {
        Ok((path, sha256)) => Ok(Reply::ok(json!({ "path": path, "sha256": sha256 }))),
        Err(current) => Ok(Reply {
            status: 409,
            ..Reply::ok(json!({ "error": {
                "code": "STALE_BASE",
                "message": "the file changed since it was read",
                "sha256": current,
            }}))
        }),
    }
}

/// `POST /v1/projects/:p/workspace/file/ink` `{path}`: the scene node that holds the ink of an
/// existing repo doc, created on first use. Ink is then read with `GET .../scene?root=<nodeId>` and
/// written with `POST .../scene/ops`; the `.md` file is never touched. Needs the scene write role.
pub async fn ink(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let body = call.json_body(super::SMALL_BODY).await?;
    let path = str_field(&body, "path").to_owned();
    let actor = call.actor();
    let (project, key) = blocking(&call.st, move |st| {
        authorize(st, &actor, &project, true)?;
        let root = bound_root(st, &project)?;
        let (section, _) = parse_rel(&path)?;
        let file = resolve(&root, &path)?;
        let key = canonical_key(&root, section, &file)?;
        Ok((project, key))
    })
    .await?;
    let (node_id, created) = call
        .st
        .scene
        .ensure_repo_doc(&project, &key)
        .await
        .map_err(scene_error)?;
    if created {
        call.st.scene_committed(&project);
    }
    Ok(Reply::ok(
        json!({ "path": key, "nodeId": node_id, "created": created }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_read_again_only_after_the_file_changed() {
        let dir = cboard_testdir::tempdir().unwrap();
        let file = dir.path().join("a.md");
        let write = |text: &str, age: u64| {
            fs::write(&file, text).unwrap();
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            let f = fs::File::options().write(true).open(&file).unwrap();
            f.set_modified(at).unwrap();
        };
        let titles = Titles::default();
        let title = || titles.of(&file, &fs::symlink_metadata(&file).unwrap());
        write("# One", 60);
        assert_eq!((title(), title()), ("One".into(), "One".into()));
        assert_eq!(titles.opened(), 1);
        write("# Two", 30);
        assert_eq!((title(), titles.opened()), ("Two".into(), 2));
        // Changed just now: the next change could carry the same time, so it is not remembered.
        write("# Six", 0);
        assert_eq!((title(), title()), ("Six".into(), "Six".into()));
        assert_eq!(titles.opened(), 4);
    }

    #[test]
    fn a_listing_forgets_the_files_it_no_longer_returns_and_the_memory_is_bounded() {
        let dir = cboard_testdir::tempdir().unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        let files = ["a/x.md", "a/y.md", "b/z.md"].map(|name| {
            let file = dir.path().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "# T").unwrap();
            let f = fs::File::options().write(true).open(&file).unwrap();
            f.set_modified(old).unwrap();
            file
        });
        let titles = Titles::default();
        for file in &files {
            titles.of(file, &fs::symlink_metadata(file).unwrap());
        }
        let listed = HashSet::from([files[0].clone()]);
        titles.keep(&dir.path().join("a"), &listed);
        let mut left: Vec<PathBuf> = titles.known().keys().cloned().collect();
        left.sort();
        assert_eq!(left, [files[0].clone(), files[2].clone()]);

        for i in 0..TITLES_MAX {
            let entry = Title {
                len: 0,
                modified: old,
                title: String::new(),
            };
            titles.known().insert(PathBuf::from(i.to_string()), entry);
        }
        titles.of(&files[1], &fs::symlink_metadata(&files[1]).unwrap());
        assert!(titles.known().len() <= TITLES_MAX);
        assert!(titles.known().contains_key(&files[1]));
    }

    #[test]
    fn walk_stops_at_the_depth_and_scan_limits() {
        let dir = cboard_testdir::tempdir().unwrap();
        let mut deep = dir.path().to_path_buf();
        for i in 0..4 {
            fs::write(deep.join(format!("l{i}.md")), "x").unwrap();
            deep.push(format!("d{i}"));
            fs::create_dir(&deep).unwrap();
        }
        let mut out = Vec::new();
        assert!(!walk(dir.path(), "docs/", 2, 100, &mut out));
        out.sort();
        assert_eq!(out, ["docs/d0/d1/l2.md", "docs/d0/l1.md", "docs/l0.md"]);

        let mut out = Vec::new();
        assert!(walk(dir.path(), "docs/", 32, 2, &mut out));
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn read_errors_never_report_a_blocked_write() {
        let denied = read_error(&io::Error::from(io::ErrorKind::PermissionDenied));
        assert_eq!((denied.status, denied.code), (403, "READ_DENIED"));
        let missing = read_error(&io::Error::from(io::ErrorKind::NotFound));
        assert_eq!(missing.status, 404);
        let blocked = io_error(&io::Error::from(io::ErrorKind::PermissionDenied));
        assert_eq!((blocked.status, blocked.code), (423, "WRITE_BLOCKED"));
    }

    #[test]
    fn loopback_includes_mapped_ipv4() {
        for ok in ["127.0.0.1", "127.9.9.9", "::1", "::ffff:127.0.0.1"] {
            assert!(is_loopback(ok.parse().unwrap()), "{ok}");
        }
        for no in ["192.168.1.5", "::ffff:192.168.1.5", "0.0.0.0", "fe80::1"] {
            assert!(!is_loopback(no.parse().unwrap()), "{no}");
        }
    }

    #[test]
    fn display_root_strips_the_verbatim_prefix() {
        assert_eq!(display_root(Path::new(r"\\?\C:\repo")), r"C:\repo");
        assert_eq!(
            display_root(Path::new(r"\\?\UNC\srv\share")),
            r"\\srv\share"
        );
        assert_eq!(display_root(Path::new("/home/x")), "/home/x");
    }
}
