//! The graph tools: the definitions served by `tools/list` (`tools.json`, the SDK's rendering of the
//! zod schemas, verbatim from the golden fixture) and their handlers. A handler receives arguments
//! already validated against the definition's `inputSchema` (`schema::validate`).

use super::{
    budget::{cut_text, fit_budget, fit_list, fits_budget, shrink_node_body, List, BUDGET},
    fail_result, ok_result, tools_board, tools_journal, ToolFail,
};
use crate::{
    app::AppState,
    routes::graph::{submit, SubmitFail},
};
use axum::http::HeaderMap;
use base64::{
    alphabet,
    engine::{general_purpose::GeneralPurposeConfig, DecodePaddingMode, GeneralPurpose},
    Engine,
};
use cboard_core::ids::Id;
use cboard_core::{
    graph::freshness::{classify, SyncStatus},
    graph::pack::DEFAULT_TOKEN_BUDGET,
    graph::registry::{registry, KNOWLEDGE_LAYERS},
    policy::{Action, Surface},
    text::utf16_len,
};
use cboard_storage::{
    access::{self, Principal},
    graph::{
        contributions::get_contribution_status,
        read::{GraphQuery, Reader},
        GResult,
    },
    workspaces,
};
use rusqlite::OptionalExtension;
use serde_json::{json, Map, Value};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// A tool result over this many bytes is replaced by a "narrow the request" notice.
const RESULT_LIMIT: usize = 90_000;
/// Board and journal results may be larger: 10 journal entries of 20,000 characters fit.
const BOARD_RESULT_LIMIT: usize = 1024 * 1024;
const SEARCH_BODY_LIMIT: usize = 300;
const DEFAULT_QUERY_LIMIT: i64 = 20;

static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("tools.json")).expect("tools.json is a JSON array")
});

static GUIDE: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("guide.json")).expect("guide.json is JSON"));

/// The tool objects of `tools/list`, in registration order.
pub fn definitions() -> &'static [Value] {
    &TOOLS
}

pub fn find(name: &str) -> Option<&'static Value> {
    TOOLS.iter().find(|t| t["name"] == name)
}

pub(super) type Args = Map<String, Value>;
pub(super) type Out = Result<Value, ToolFail>;

pub(super) fn text(a: &Args, k: &str) -> Option<String> {
    a.get(k)?.as_str().map(str::to_owned)
}

pub(super) fn uuid(a: &Args, k: &str) -> Option<String> {
    text(a, k).map(|s| s.to_ascii_lowercase())
}

fn strings(a: &Args, k: &str) -> Option<Vec<String>> {
    a.get(k)?.as_array().map(|v| {
        v.iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect()
    })
}

pub(super) fn int(a: &Args, k: &str) -> Option<i64> {
    a.get(k)?.as_i64()
}

fn flag(a: &Args, k: &str) -> bool {
    a.get(k).and_then(Value::as_bool).unwrap_or(false)
}

/// Returned when an MCP client calls a project-scoped tool with no open project.
pub const NO_ACTIVE_PROJECT_MSG: &str =
    "No project is currently open in cboard. Open a project in the cboard window first.";

/// Request header that binds a local MCP request to one project, whatever the window has open.
pub const PROJECT_HEADER: &str = "x-cboard-project";

const BAD_PROJECT_MSG: &str = "X-Cboard-Project must be exactly one project UUID.";

/// The project binding of one HTTP request, read once from its headers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Binding {
    /// No header: the project open in the cboard window.
    Open,
    /// A well-formed project id (lowercase).
    Project(String),
    /// Empty, repeated, non-text or not a UUID.
    Bad,
}

/// The project id of a `/mcp/p/<uuid>` path (lowercase), None for any other path or a bad id.
pub fn project_in_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/mcp/p/")?;
    // The hyphenated form only: `parse_rfc4122` must not be the one to decide what a URL may spell.
    if rest.len() != 36 {
        return None;
    }
    Id::parse_rfc4122(rest)
        .ok()
        .map(|id| id.to_string().to_ascii_lowercase())
}

impl Binding {
    /// A `/mcp/p/<uuid>` path binds the request to that project; `X-Cboard-Project` may repeat
    /// it but not name another one.
    pub fn from_request(path: &str, headers: &HeaderMap) -> Self {
        let from_header = Self::from_headers(headers);
        if !path.starts_with("/mcp/p/") {
            return from_header;
        }
        let Some(id) = project_in_path(path) else {
            return Self::Bad;
        };
        match from_header {
            Self::Open => Self::Project(id),
            Self::Project(h) if h == id => Self::Project(id),
            _ => Self::Bad,
        }
    }

    pub fn from_headers(headers: &HeaderMap) -> Self {
        let mut values = headers.get_all(PROJECT_HEADER).iter();
        match (values.next(), values.next()) {
            (None, _) => Self::Open,
            (Some(v), None) => v
                .to_str()
                .ok()
                .and_then(|s| Id::parse_rfc4122(s.trim()).ok())
                .map_or(Self::Bad, |id| {
                    Self::Project(id.to_string().to_ascii_lowercase())
                }),
            _ => Self::Bad,
        }
    }
}

/// The project one MCP message runs against: the bound project when it exists, else the open
/// project, read exactly once so a window switch mid-call cannot redirect it.
pub(super) async fn resolve_project(
    st: &Arc<AppState>,
    binding: &Binding,
) -> Result<String, ToolFail> {
    match binding {
        Binding::Open => st
            .active_project_id
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| ToolFail::new("NO_ACTIVE_PROJECT", NO_ACTIVE_PROJECT_MSG)),
        Binding::Bad => Err(ToolFail::new("BAD_PROJECT", BAD_PROJECT_MSG)),
        Binding::Project(id) => {
            let id = id.clone();
            blocking(st, move |st| {
                let conn = st.db.reader()?;
                let found = conn
                    .query_row("SELECT 1 FROM projects WHERE id = ?1", [&id], |_| Ok(()))
                    .optional()?;
                match found {
                    Some(()) => Ok(id),
                    None => Err(ToolFail::new(
                        "PROJECT_NOT_FOUND",
                        format!("project {id} is not on this local server; open or create it in cboard, or rerun `cboard connect --project <id>`"),
                    )),
                }
            })
            .await
        }
    }
}

/// Runs blocking storage work off the async runtime.
pub(super) async fn blocking<T: Send + 'static>(
    st: &Arc<AppState>,
    f: impl FnOnce(&AppState) -> Result<T, ToolFail> + Send + 'static,
) -> Result<T, ToolFail> {
    let st = Arc::clone(st);
    tokio::task::spawn_blocking(move || f(&st))
        .await
        .map_err(ToolFail::internal)?
}

/// `authorize(graph.read)` and a reader at the access it decided.
async fn read<T: Send + 'static>(
    st: &Arc<AppState>,
    principal: Principal,
    project: String,
    f: impl FnOnce(&Reader<'_>) -> GResult<T> + Send + 'static,
) -> Result<T, ToolFail> {
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let access = access::authorize(
            &conn,
            st.now(),
            &principal,
            &project,
            Action::GraphRead,
            None,
        )?;
        let reader = Reader::new(&conn, &access.id, access.read_context)?;
        Ok(f(&reader)?)
    })
    .await
}

/// Runs a tool: validates `args` against its schema, then the handler. Always a `CallToolResult`.
pub async fn call(
    st: &Arc<AppState>,
    principal: Principal,
    binding: &Binding,
    def: &Value,
    args: &Value,
) -> Value {
    let name = def["name"].as_str().unwrap_or_default();
    let a = match super::schema::validate(&def["inputSchema"], args) {
        Ok(a) => a,
        Err(issues) => {
            let msg =
                format!("Input validation error: Invalid arguments for tool {name}: {issues}");
            return json!({"isError": true, "content": [{"type": "text", "text": msg}]});
        }
    };
    // The guide is the one tool without a project.
    if name == "graph_guide" {
        return ok_result(&GUIDE, result_limit(name));
    }
    let id = match resolve_project(st, binding).await {
        Ok(id) => id,
        Err(f) => return fail_result(&f),
    };
    let p = principal;
    let out = match name {
        "whoami" => whoami(st, id).await,
        "get_project" => get_project(st, p, id, a).await,
        "query_graph" => query_graph(st, p, id, a).await,
        "get_graph_node" => get_graph_node(st, p, id, a).await,
        "query_graph_edges" => query_graph_edges(st, p, id, a).await,
        "graph_paths" => graph_paths(st, p, id, a).await,
        "graph_changed_since" => graph_changed_since(st, p, id, a).await,
        "graph_activity" => graph_activity(st, p, id, a).await,
        "submit_contribution" => submit_contribution(st, p, id, a).await,
        "get_contribution_status" => contribution_status(st, p, id, a).await,
        "graph_health" => graph_health(st, p, id, a).await,
        "render_view" => render_view(st, p, id, a).await,
        "list_boards" => tools_board::list_boards(st, p, id, a).await,
        "read_human_board" => tools_board::read_board(st, p, id, a, Surface::Human).await,
        "read_ai_board" => tools_board::read_board(st, p, id, a, Surface::Ai).await,
        "render_board_snapshot" => tools_board::render_board_snapshot(st, p, id, a).await,
        "create_ai_board" => tools_board::create_ai_board(st, p, id, a).await,
        "apply_ai_board_ops" => tools_board::apply_ai_board_ops(st, p, id, a).await,
        "list_journal_entries" => tools_journal::list_journal_entries(st, p, id, a).await,
        "add_journal_entry" => tools_journal::add_journal_entry(st, p, id, a).await,
        "update_journal_entry" => tools_journal::update_journal_entry(st, p, id, a).await,
        "query_scene" => super::tools_scene::query_scene(st, p, id, a).await,
        "read_scene_node" => super::tools_scene::read_scene_node(st, p, id, a).await,
        "write_scene_ops" => super::tools_scene::write_scene_ops(st, p, id, a).await,
        "get_design_tokens" => super::tools_scene::get_design_tokens(st, p, id, a).await,
        "inspect_ui_frame" => super::tools_scene::inspect_ui_frame(st, p, id, a).await,
        "graph_pack" => graph_pack(st, p, id, a).await,
        "impacted_tests" => impacted_tests(st, p, id, a).await,
        other => Err(ToolFail::internal(format!("tool {other} has no handler"))),
    };
    match out {
        Ok(data) => ok_result(&data, result_limit(name)),
        Err(f) => fail_result(&f),
    }
}

fn result_limit(name: &str) -> usize {
    const BOARD_TOOLS: [&str; 9] = [
        "list_boards",
        "read_human_board",
        "read_ai_board",
        "render_board_snapshot",
        "create_ai_board",
        "apply_ai_board_ops",
        "list_journal_entries",
        "add_journal_entry",
        "update_journal_entry",
    ];
    if BOARD_TOOLS.contains(&name) {
        BOARD_RESULT_LIMIT
    } else {
        RESULT_LIMIT
    }
}

async fn whoami(st: &Arc<AppState>, id: String) -> Out {
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let Some(title) = conn
            .query_row("SELECT title FROM projects WHERE id = ?1", [&id], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        else {
            return Err(ToolFail::new("NO_ACTIVE_PROJECT", NO_ACTIVE_PROJECT_MSG));
        };
        let user = cboard_storage::users::get(&conn, &st.local_user)?;
        let display_name = user
            .as_ref()
            .and_then(|u| u["display_name"].as_str())
            .map(str::to_owned);
        Ok(json!({
            "project": { "id": id, "title": title },
            "user": { "id": st.local_user, "display_name": display_name },
            "role": "owner",
            "readOnly": false,
        }))
    })
    .await
}

async fn get_project(st: &Arc<AppState>, p: Principal, id: String, _a: Args) -> Out {
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let access = access::authorize(&conn, st.now(), &p, &id, Action::GraphRead, None)?;
        Ok(json!({"project": access.to_json(), "registry": registry()}))
    })
    .await
}

fn graph_query(a: &Args) -> GraphQuery {
    GraphQuery {
        text: text(a, "text"),
        types: strings(a, "types"),
        layers: strings(a, "layers"),
        statuses: strings(a, "statuses"),
        node_id: uuid(a, "node_id"),
        depth: int(a, "depth"),
        limit: int(a, "limit"),
        cursor: text(a, "cursor"),
        relations: strings(a, "relations"),
        direction: text(a, "direction"),
        include_inactive: flag(a, "include_inactive"),
        since: int(a, "since"),
        derivations: strings(a, "derivations"),
        client_key: text(a, "client_key"),
        namespace: text(a, "namespace"),
        incident_edges: flag(a, "incident_edges"),
        // Skeleton reads are HTTP-only (#312); MCP keeps full reads within its tool budget.
        skeleton: false,
    }
}

/// `searchGraph`: a plain text search (no traversal) covers the knowledge layers unless the caller
/// scopes it; text-search bodies are trimmed; the result is fitted to the budget.
async fn query_graph(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let mut q = graph_query(&a);
    q.limit.get_or_insert(DEFAULT_QUERY_LIMIT);
    let incident = q.incident_edges;
    let searching = q.text.as_deref().is_some_and(|t| !t.is_empty());
    if searching
        && q.depth.unwrap_or(0) == 0
        && q.layers.is_none()
        && q.types.is_none()
        && q.node_id.is_none()
        && q.client_key.as_deref().is_none_or(str::is_empty)
    {
        q.layers = Some(KNOWLEDGE_LAYERS.iter().map(|l| (*l).to_owned()).collect());
    }
    let (mut result, demoted) =
        read_synced(st, p, id, &a, move |r| r.query_graph_ranked(&q)).await?;
    if searching {
        for n in result["nodes"].as_array_mut().into_iter().flatten() {
            let body = n["body"].as_str().unwrap_or_default();
            if utf16_len(body) > SEARCH_BODY_LIMIT {
                n["body"] = cut_text(body, SEARCH_BODY_LIMIT).to_owned().into();
                n["bodyTruncated"] = true.into();
            }
        }
    }
    Ok(fit_budget(result, incident, &demoted))
}

/// `read` for a tool that takes `head_commit`: a usable one adds `sync_status` to the result.
/// `f` returns the result and whatever else the handler needs.
async fn read_synced<T: Send + 'static>(
    st: &Arc<AppState>,
    principal: Principal,
    project: String,
    a: &Args,
    f: impl FnOnce(&Reader<'_>) -> GResult<(Value, T)> + Send + 'static,
) -> Result<(Value, T), ToolFail> {
    let head = text(a, "head_commit")
        .map(|h| h.to_ascii_lowercase())
        .filter(|h| (7..=40).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_hexdigit()));
    let (mut result, extra, synced, project) = read(st, principal, project, move |r| {
        let (result, extra) = f(r)?;
        let synced = match head {
            Some(head) => synced_commit(r)?.map(|synced| (synced, head)),
            None => None,
        };
        Ok((result, extra, synced, r.project_id().to_owned()))
    })
    .await?;
    if let Some((synced, head)) = synced {
        if let Some(status) = sync_status(st, project, synced, head).await? {
            result["sync_status"] = status.as_str().into();
        }
    }
    Ok((result, extra))
}

async fn graph_pack(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let target = text(&a, "target").unwrap_or_default();
    let budget = int(&a, "token_budget").map_or(DEFAULT_TOKEN_BUDGET, |n| n as usize);
    let (result, ()) = read_synced(st, p, id, &a, move |r| {
        Ok((r.graph_pack(&target, budget)?, ()))
    })
    .await?;
    Ok(result)
}

async fn impacted_tests(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let paths = strings(&a, "paths").unwrap_or_default();
    let symbols = strings(&a, "symbols").unwrap_or_default();
    if paths.is_empty() && symbols.is_empty() {
        return Err(invalid_request("Give a non-empty paths or symbols."));
    }
    let (result, ()) = read_synced(st, p, id, &a, move |r| {
        Ok((r.impacted_tests(&paths, &symbols)?, ()))
    })
    .await?;
    Ok(result)
}

/// The commit of the synced code graph; None without a repository node the caller may read.
fn synced_commit(r: &Reader<'_>) -> GResult<Option<String>> {
    let found = r.query_graph(&GraphQuery {
        types: Some(vec!["repository".to_owned()]),
        layers: Some(vec!["project_context".to_owned()]),
        limit: Some(1),
        ..Default::default()
    })?;
    Ok(found["nodes"][0]["provenance"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|p| p["commit"].as_str())
        .map(str::to_owned))
}

/// Compares the synced commit with the caller's `HEAD`. Ancestry comes from Git in the project's
/// bound workspace root (linked worktrees share its objects); both arguments are hex SHAs.
async fn sync_status(
    st: &Arc<AppState>,
    project: String,
    synced: String,
    head: String,
) -> Result<Option<SyncStatus>, ToolFail> {
    blocking(st, move |st| {
        Ok(classify(&synced, &head, || {
            let conn = st.db.reader().ok()?;
            let root = workspaces::get_root(&conn, &project).ok()??;
            drop(conn);
            is_ancestor(&root, &synced, &head)
        }))
    })
    .await
}

/// `git merge-base --is-ancestor`, killed after 1.5 s; None when Git cannot tell.
fn is_ancestor(root: &str, synced: &str, head: &str) -> Option<bool> {
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    if !hex(synced) || !hex(head) {
        return None;
    }
    let mut command = Command::new("git");
    command
        .args(["merge-base", "--is-ancestor", synced, head])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return match status.code() {
                    Some(0) => Some(true),
                    Some(1) => Some(false),
                    _ => None,
                }
            }
            Ok(None) if started.elapsed() < Duration::from_millis(1500) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn ids_of(result: &Value, key: &str) -> Vec<String> {
    result[key]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| x["id"].as_str().unwrap_or_default().to_owned())
        .collect()
}

async fn get_graph_node(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let node = uuid(&a, "node_id").unwrap_or_default();
    let (cursor, inactive) = (uuid(&a, "edge_cursor"), flag(&a, "include_inactive"));
    let r = read(st, p, id, move |r| {
        r.get_node(&node, cursor.as_deref(), inactive)
    })
    .await?;
    let ids = ids_of(&r, "edges");
    let at = |n: usize| ids.get(n - 1).cloned().unwrap_or_default();
    Ok(fit_list(
        r,
        &List {
            key: "edges",
            notice:
                "Edges trimmed to fit the size budget; continue with nextEdgeCursor as edge_cursor.",
            cursor_field: Some("nextEdgeCursor"),
            cursor_at: Some(&at),
            shrink: Some(&shrink_node_body),
        },
    ))
}

async fn query_graph_edges(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let (namespace, cursor, layers) = (
        text(&a, "namespace"),
        uuid(&a, "cursor"),
        strings(&a, "layers"),
    );
    let (limit, inactive, since) = (
        int(&a, "limit").unwrap_or(200),
        flag(&a, "include_inactive"),
        int(&a, "since"),
    );
    let r = read(st, p, id, move |r| {
        r.query_edges(
            namespace.as_deref(),
            cursor.as_deref(),
            limit,
            inactive,
            since,
            layers.as_deref(),
            false,
        )
    })
    .await?;
    let ids = ids_of(&r, "edges");
    let at = |n: usize| ids.get(n - 1).cloned().unwrap_or_default();
    Ok(fit_list(
        r,
        &List {
            key: "edges",
            notice:
                "Edges trimmed to fit the size budget; continue with nextCursor or lower limit.",
            cursor_field: Some("nextCursor"),
            cursor_at: Some(&at),
            shrink: None,
        },
    ))
}

async fn graph_paths(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let (from, to) = (
        uuid(&a, "from").unwrap_or_default(),
        uuid(&a, "to").unwrap_or_default(),
    );
    let depth = int(&a, "max_depth").unwrap_or(4);
    let r = read(st, p, id, move |r| r.paths(&from, &to, depth)).await?;
    // A prefix of a path is not a path: over budget, answer with an empty one.
    Ok(if fits_budget(&r, BUDGET) {
        r
    } else {
        json!({"path": [], "edges": [], "revision": r["revision"], "truncated": true,
               "notice": "A path was found but is too large to show inline; try a smaller max_depth."})
    })
}

async fn graph_changed_since(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let revision = int(&a, "revision").unwrap_or(0);
    let limit = int(&a, "limit").unwrap_or(100);
    let (cursor, layers) = (text(&a, "cursor"), strings(&a, "layers"));
    let offset = cursor
        .as_deref()
        .and_then(|c| c.split(':').nth(1))
        .and_then(|o| o.parse::<usize>().ok())
        .unwrap_or(0);
    let mut r = read(st, p, id, move |r| {
        r.changed_since(revision, limit, cursor.as_deref(), layers.as_deref())
    })
    .await?;
    if let Some(gap) = r
        .get("retentionGap")
        .and_then(|g| g["boundaryRevision"].as_i64())
    {
        r["retentionGap"]["message"] = format!(
            "Code history before revision {gap} was compacted; do a full query_graph read."
        )
        .into();
    }
    let head = r["head"].as_i64().unwrap_or(0);
    let at = |n: usize| format!("{head}:{}", offset + n);
    Ok(fit_list(
        r,
        &List {
            key: "changes",
            notice: "Changes trimmed to fit the size budget; continue with nextCursor.",
            cursor_field: Some("nextCursor"),
            cursor_at: Some(&at),
            shrink: None,
        },
    ))
}

async fn graph_activity(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let actor = match &p {
        Principal::Agent(agent) => Some(agent.id.clone()),
        Principal::LocalAgent { id, .. } => Some(id.clone()),
        Principal::Human { id } => Some(id.clone()),
        Principal::Anonymous => None,
    };
    let limit = int(&a, "limit").unwrap_or(30);
    let layers = strings(&a, "layers");
    let r = read(st, p, id, move |r| {
        r.activity(actor.as_deref(), limit, layers.as_deref())
    })
    .await?;
    Ok(fit_list(
        r,
        &List {
            key: "items",
            notice: "Older items dropped to fit the size budget; use a lower limit or layers.",
            cursor_field: None,
            cursor_at: None,
            shrink: None,
        },
    ))
}

fn invalid_request(message: &str) -> ToolFail {
    ToolFail::new("INVALID_REQUEST", message)
}

/// Exactly one of the plain or base64 form; the decoded JSON is validated by the contribution service.
fn submitted(a: &Args) -> Result<Value, ToolFail> {
    let (plain, encoded) = (
        a.get("contribution"),
        a.get("contribution_b64").and_then(Value::as_str),
    );
    match (plain, encoded) {
        (Some(v), None) => Ok(v.clone()),
        (Some(_), Some(_)) | (None, None) => Err(invalid_request(
            "Pass exactly one of contribution or contribution_b64.",
        )),
        (None, Some(e)) => {
            let body = e.trim_end_matches('=');
            let padding = e.len() - body.len();
            if padding > 2
                || e.len() % 4 != 0
                || !body
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
            {
                return Err(invalid_request("contribution_b64 is not valid base64."));
            }
            // Node's Buffer decoder ignores stray trailing bits; so does this engine.
            let engine = GeneralPurpose::new(
                &alphabet::STANDARD,
                GeneralPurposeConfig::new()
                    .with_decode_allow_trailing_bits(true)
                    .with_decode_padding_mode(DecodePaddingMode::Indifferent),
            );
            let bytes = engine
                .decode(e)
                .map_err(|_| invalid_request("contribution_b64 is not valid base64."))?;
            serde_json::from_str(&String::from_utf8_lossy(&bytes))
                .map_err(|_| invalid_request("contribution_b64 does not decode to JSON."))
        }
    }
}

async fn submit_contribution(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let raw = submitted(&a)?;
    blocking(st, move |st| {
        submit(st, &p, &id, &raw).map_err(|e| match e {
            SubmitFail::Access(e) => e.into(),
            SubmitFail::Graph(e) => e.into(),
        })
    })
    .await
}

async fn contribution_status(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let contribution = text(&a, "contribution_id").unwrap_or_default();
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let access = access::authorize(&conn, st.now(), &p, &id, Action::GraphContribute, None)?;
        let Some(agent_id) = p.agent_id().map(str::to_owned) else {
            return Err(ToolFail::new(
                "FORBIDDEN",
                "Agent contribution access required.",
            ));
        };
        Ok(get_contribution_status(
            &conn,
            &access.id,
            &contribution,
            &agent_id,
        )?)
    })
    .await
}

async fn graph_health(st: &Arc<AppState>, p: Principal, id: String, _a: Args) -> Out {
    let now = st.now();
    read(st, p, id, move |r| r.health(now)).await
}

async fn render_view(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let (view, cursor) = (text(&a, "view").unwrap_or_default(), uuid(&a, "cursor"));
    read(st, p, id, move |r| {
        r.render_document(&view, cursor.as_deref())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_graph_definitions_are_complete() {
        let names: Vec<&str> = definitions()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        // 22 graph/board/journal tools plus 5 scene tools (M2).
        assert_eq!(names.len(), 29);
        assert!(!names.contains(&"list_projects"));
        for t in definitions() {
            assert!(t["inputSchema"]["type"] == "object", "{}", t["name"]);
            assert!(
                t["inputSchema"]["properties"]
                    .as_object()
                    .is_none_or(|p| !p.contains_key("project_id")),
                "{}: project_id property must be removed",
                t["name"]
            );
            assert!(
                t["inputSchema"]["required"]
                    .as_array()
                    .is_none_or(|r| !r.iter().any(|v| v == "project_id")),
                "{}: project_id required entry must be removed",
                t["name"]
            );
            assert!(
                t["annotations"]["readOnlyHint"].is_boolean(),
                "{}",
                t["name"]
            );
        }
        assert!(find("query_graph").is_some() && find("nope").is_none());
    }

    #[test]
    fn mcp_graph_contribution_forms() {
        let mut a = Args::new();
        assert_eq!(
            submitted(&a).unwrap_err().message,
            "Pass exactly one of contribution or contribution_b64."
        );
        a.insert("contribution".into(), json!({"contributionId": "x"}));
        assert_eq!(submitted(&a).unwrap(), json!({"contributionId": "x"}));
        a.insert("contribution_b64".into(), "e30=".into());
        assert_eq!(submitted(&a).unwrap_err().code, "INVALID_REQUEST");
        a.remove("contribution");
        assert_eq!(submitted(&a).unwrap(), json!({}));
        for (bad, msg) in [
            ("abc", "contribution_b64 is not valid base64."),
            ("e30@", "contribution_b64 is not valid base64."),
            ("e3==x", "contribution_b64 is not valid base64."),
            ("aGVsbG8=", "contribution_b64 does not decode to JSON."),
        ] {
            a.insert("contribution_b64".into(), bad.into());
            assert_eq!(submitted(&a).unwrap_err().message, msg, "{bad}");
        }
    }
}
