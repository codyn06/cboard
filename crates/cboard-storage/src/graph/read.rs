//! Graph reads (packages/graph read.ts): query (ranked text search, traversal, listings), node,
//! paths, changed_since, activity, edges, view pages. Every read is one snapshot, filtered by the
//! visibility CTEs of `visibility.rs`. Results are the JSON objects the Node API returns.

use super::search::{self, FtsQuery, Strict};
use super::visibility::{
    edge_base, edges_by_id, graph_visibility, node_visible, node_where, visibility_over,
    EDGE_HEADS, NODES_BY_HEAD, NODE_HEADS,
};
use super::*;
use cboard_core::graph::registry::CLOSED_STATUSES;
use serde_json::{json, Map};
use std::collections::HashSet;

#[derive(Debug, Default, Clone)]
pub struct GraphQuery {
    pub text: Option<String>,
    pub types: Option<Vec<String>>,
    pub layers: Option<Vec<String>>,
    pub statuses: Option<Vec<String>>,
    pub node_id: Option<String>,
    pub depth: Option<i64>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
    pub relations: Option<Vec<String>>,
    pub direction: Option<String>,
    pub include_inactive: bool,
    /// Only nodes in one of these lifecycles (`active`, `superseded`, `merged_into`, `withdrawn`).
    /// INV: naming one that is not `active` reads it also without `include_inactive`.
    pub lifecycles: Option<Vec<String>>,
    /// Only heads written after this graph revision; not combinable with text or depth.
    pub since: Option<i64>,
    pub derivations: Option<Vec<String>>,
    pub client_key: Option<String>,
    pub namespace: Option<String>,
    /// Also return edges with only one endpoint on this page.
    pub incident_edges: bool,
    /// Lean page for large graph views (#312): skeleton node fields only, no edges (page them with
    /// `query_edges`), up to [`SKELETON_LIMIT`] nodes. Not combinable with `incident_edges`.
    pub skeleton: bool,
}

const EDGE_PAGE_SIZE: usize = 300;
const EDGE_PAGE_ROUNDS: usize = 10;
const ACTIVITY_ID_CAP: usize = 25;
const ACTIVITY_BATCH_SIZE: usize = 20;
const READ_BUDGET: usize = 74000;
/// Skeleton reads (#312): node and edge pages without bodies, properties or provenance, so a graph
/// view can load thousands of nodes per request. The full read keeps READ_BUDGET and 300 nodes.
pub const SKELETON_LIMIT: i64 = 2000;
const SKELETON_EDGE_LIMIT: i64 = 5000;
const SKELETON_BUDGET: usize = 1_000_000;
const SKELETON_NODE_KEYS: [&str; 10] = [
    "id",
    "type",
    "layer",
    "title",
    "status",
    "lifecycle",
    "derivation",
    "revision",
    "graphRevision",
    "namespace",
];
const SKELETON_EDGE_KEYS: [&str; 5] = ["id", "from", "to", "type", "lifecycle"];

/// Keeps only `keys` of a node or edge object.
// shortcut: strips after node_json/edge_json rather than selecting fewer columns; bodies are capped
// at 8 KB/32 KB, so this is cheap. Move the projection into SQL if body reads show up in profiles.
fn project(v: Value, keys: &[&str]) -> Value {
    match v {
        Value::Object(mut m) => {
            m.retain(|k, _| keys.contains(&k.as_str()));
            Value::Object(m)
        }
        other => other,
    }
}

/// A reader of one project. `read_context` is the access decision (project member): it unlocks
/// repository-derived nodes, unpublished nodes and inactive revisions.
pub struct Reader<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) pid: String,
    pub(crate) ctx: bool,
}

/// One read snapshot: the base parameters and the graph head revision.
pub(crate) struct Session<'a> {
    pub conn: &'a Connection,
    pub pid: String,
    pub ctx: bool,
    pub inc: bool,
    pub revision: i64,
}

impl Session<'_> {
    pub(crate) fn params(&self) -> Params {
        vec![
            (":pid", text(&self.pid)),
            (":ctx", flag(self.ctx)),
            (":inc", flag(self.inc)),
        ]
    }

    pub(crate) fn rows<T>(
        &self,
        sql: &str,
        extra: Params,
        f: impl FnMut(&rusqlite::Row<'_>) -> GResult<T>,
    ) -> GResult<Vec<T>> {
        let mut p = self.params();
        p.extend(extra);
        query_all(self.conn, sql, &p, f)
    }

    pub(crate) fn edges(
        &self,
        ids: &[String],
        relations: Option<&[String]>,
        direction: &str,
        frontier: Option<&[String]>,
        incident: bool,
        include_documents: bool,
    ) -> GResult<Vec<Value>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids_sql = incident_ids_sql(incident);
        let params = vec![
            (":ids", list(Some(ids))),
            (":rels", list(relations)),
            (":frontier", list(frontier)),
            (":dir", text(direction)),
        ];
        self.edges_among(&ids_sql, params, include_documents, 601)
    }

    /// The first `cap` visible edges, in id order, among the heads that `ids_sql` lists in that
    /// order.
    fn edges_among(
        &self,
        ids_sql: &str,
        params: Params,
        include_documents: bool,
        cap: usize,
    ) -> GResult<Vec<Value>> {
        let ids = self.rows(ids_sql, params, |r| Ok(r.get::<_, String>(0)?))?;
        let sql = edges_by_id(include_documents) + "SELECT * FROM e ORDER BY id";
        let mut edges = Vec::new();
        for batch in ids.chunks(cap) {
            edges.extend(self.rows(&sql, vec![(":ids", list(Some(batch)))], edge_json)?);
            if edges.len() >= cap {
                break;
            }
        }
        edges.truncate(cap);
        Ok(edges)
    }
}

/// Head edges `g` that match `filter` and hold `:nodeid` or one of `:ids` at `end`, sought by the
/// endpoint index.
fn edge_ids_at(end: &str, one: bool, filter: &str) -> String {
    let index = if end == "from_id" {
        "graph_edges_from"
    } else {
        "graph_edges_to"
    };
    let (list, value) = if one {
        ("", ":nodeid")
    } else {
        ("json_each(:ids) x CROSS JOIN ", "x.value")
    };
    format!(
        "SELECT g.id FROM {list}graph_edges g INDEXED BY {index}
         CROSS JOIN graph_edge_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision
         WHERE g.project_id=:pid AND g.{end}={value} AND {filter}"
    )
}

fn node_edge_ids_sql() -> String {
    let after = "(:ecur IS NULL OR g.id>:ecur)";
    format!(
        "{} UNION {} ORDER BY 1",
        edge_ids_at("from_id", true, after),
        edge_ids_at("to_id", true, after)
    )
}

/// The edges of a node page: both ends on it, or one with `incident`.
fn incident_ids_sql(incident: bool) -> String {
    let both = if incident {
        ""
    } else {
        "g.to_id IN (SELECT value FROM json_each(:ids)) AND "
    };
    let filter = format!(
        "{both}(:rels IS NULL OR g.type IN (SELECT value FROM json_each(:rels)))
         AND (:frontier IS NULL OR (:dir<>'in' AND g.from_id IN (SELECT value FROM json_each(:frontier)))
              OR (:dir<>'out' AND g.to_id IN (SELECT value FROM json_each(:frontier))))"
    );
    let from = edge_ids_at("from_id", false, &filter);
    if incident {
        format!(
            "{from} UNION {} ORDER BY 1",
            edge_ids_at("to_id", false, &filter)
        )
    } else {
        // DISTINCT: a repeated id in `:ids` must not repeat its edge.
        format!("SELECT DISTINCT id FROM ({from}) ORDER BY 1")
    }
}

/// Where a change page starts: rows after this (graph_revision, kind, id, revision).
struct ChangeKey {
    graph_revision: i64,
    kind: String,
    id: String,
    revision: i64,
}

struct ChangeCursor {
    head: i64,
    /// Rows before the page. Skipped one by one only when the cursor has no `key`.
    offset: i64,
    key: Option<ChangeKey>,
}

/// Past this many rows a change cursor names the last change, so the next page seeks to it instead
/// of skipping every row before it. Below, skipping is cheap and the cursor stays `head:offset`.
const KEYED_AFTER: i64 = 500;

/// The cursor after `last`, the change at position `offset` of the list at graph revision `head`.
pub fn change_cursor_after(head: i64, offset: i64, last: Option<&Value>) -> String {
    match last {
        Some(c) if offset > KEYED_AFTER => keyed_cursor(head, offset, c),
        _ => format!("{head}:{offset}"),
    }
}

fn keyed_cursor(head: i64, offset: i64, c: &Value) -> String {
    format!(
        "{head}:{offset}:{}:{}:{}:{}",
        c["graphRevision"],
        c["kind"].as_str().unwrap_or(""),
        id_of(c),
        c["revision"],
    )
}

/// `head:offset`, or `head:offset:graphRevision:kind:id:revision`, which is sought instead.
fn change_cursor(c: &str) -> GResult<ChangeCursor> {
    let bad = || GraphError::api(400, "invalid_cursor", "Invalid change cursor");
    let num = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<i64>().ok())
            .flatten()
            .ok_or_else(bad)
    };
    let parts: Vec<&str> = c.split(':').collect();
    let key = match parts[..] {
        [_, _] => None,
        [_, _, at, kind @ ("node" | "edge"), id, revision] if is_uuid(id) => Some(ChangeKey {
            graph_revision: num(at)?,
            kind: kind.to_owned(),
            id: id.to_owned(),
            revision: num(revision)?,
        }),
        _ => return Err(bad()),
    };
    Ok(ChangeCursor {
        head: num(parts[0])?,
        offset: num(parts[1])?,
        key,
    })
}

/// The change rows after `:rev` in (graph_revision, kind, id, revision) order. Each arm walks an
/// index in graph_revision order and tests one row at a time, so `LIMIT` ends the work. `keyed`
/// starts at (`:kgr`, `:kkind`, `:kid`, `:krev`); `:low` is the first graph_revision to seek.
fn changes_sql(include_documents: bool, keyed: bool) -> String {
    let after = |at: &str, kind: &str, row: &str| {
        let key = if keyed {
            format!(" AND ({at}, '{kind}', {row}.id, {row}.revision)>(:kgr, :kkind, :kid, :krev)")
        } else {
            String::new()
        };
        format!("{at}>=:low AND +{at}>:rev{key}")
    };
    let repo_free = |kind: &str, row: &str| {
        format!("(:ctx OR NOT EXISTS (SELECT 1 FROM graph_{kind}_provenance p WHERE p.project_id={row}.project_id AND p.id={row}.id AND p.revision={row}.revision AND json_extract(p.locator,'$.kind')='repo'))")
    };
    let visible = |id: &str, filter: &str| node_visible(id, include_documents, filter);
    let ends = |row: &str| {
        format!(
            "{} AND {}",
            visible(&format!("{row}.from_id"), "1"),
            visible(&format!("{row}.to_id"), "1")
        )
    };
    let endpoint = |col: &str| {
        format!(
            "SELECT e.{col} FROM graph_edges e WHERE e.project_id=:pid AND e.graph_revision>:rev"
        )
    };
    // The head of a changed node: changed, published later, or an end of a changed edge.
    let changed = format!(
        "g.graph_revision>:rev OR EXISTS (SELECT 1 FROM graph_node_public mk WHERE mk.project_id=g.project_id AND mk.node_id=g.id AND mk.graph_revision>:rev)
         OR g.id IN ({} UNION {})",
        endpoint("from_id"),
        endpoint("to_id")
    );
    format!(
        "SELECT 'node' AS kind, r.id AS id, r.revision AS revision, r.graph_revision AS graph_revision, r.lifecycle AS lifecycle
         FROM graph_nodes r INDEXED BY graph_nodes_changed
         WHERE r.project_id=:pid AND {node_after} AND {node_repo} AND {node}
         UNION ALL SELECT 'node', r.id, r.revision, m.graph_revision, r.lifecycle
         FROM graph_node_public m
         CROSS JOIN graph_node_heads rh ON rh.project_id=m.project_id AND rh.id=m.node_id
         CROSS JOIN graph_nodes r ON r.project_id=rh.project_id AND r.id=rh.id AND r.revision=rh.revision
         WHERE m.project_id=:pid AND NOT :ctx AND {mark_after} AND r.graph_revision<=:rev AND {marked}
         UNION ALL SELECT 'edge', r.id, r.revision, r.graph_revision, r.lifecycle
         FROM graph_edges r INDEXED BY graph_edges_changed
         WHERE r.project_id=:pid AND {edge_after} AND {edge_repo} AND {edge_ends}
         AND EXISTS (SELECT 1 FROM graph_edge_heads eh CROSS JOIN graph_edges x ON x.project_id=eh.project_id AND x.id=eh.id AND x.revision=eh.revision
             WHERE eh.project_id=:pid AND eh.id=r.id AND x.graph_revision>:rev AND {head_repo} AND {head_ends})
         ORDER BY graph_revision, kind, id, revision LIMIT :lim OFFSET :off",
        node_after = after("r.graph_revision", "node", "r"),
        node_repo = repo_free("node", "r"),
        node = visible("r.id", &changed),
        // The id and revision of the mark arm are those of the head `r`.
        mark_after = after("m.graph_revision", "node", "r"),
        marked = visible("r.id", "1"),
        edge_after = after("r.graph_revision", "edge", "r"),
        edge_repo = repo_free("edge", "r"),
        edge_ends = ends("r"),
        head_repo = repo_free("edge", "x"),
        head_ends = ends("x"),
    )
}

/// Skeleton nodes after `:cursor`, one head at a time in id order: no bodies to rank, no
/// provenance, and nothing read beyond the page.
fn skeleton_sql(include_documents: bool, filter: &str) -> String {
    format!(
        "SELECT g.*, '[]' AS provenance, 0 AS is_public, 0 AS seeds_truncated, 0 AS demoted
         FROM {NODES_BY_HEAD} CROSS JOIN graph_node_types t ON t.type=g.type
         WHERE g.project_id=:pid AND h.id>coalesce(:cursor,'') AND {filter} {}
         ORDER BY h.id LIMIT :lim",
        node_where(include_documents)
    )
}

const WRITTEN_SINCE: &str =
    "SELECT 1 FROM graph_nodes WHERE project_id=:pid AND graph_revision>:since LIMIT 1";

/// One batch of edge head ids after `:scan`, in id order. `layered` keeps only edges with both ends
/// in `:layers`, inside the scan so that a batch is not spent on edges that are left out.
fn edge_page_sql(layered: bool) -> String {
    let end = |col: &str| {
        format!(
            " AND EXISTS (SELECT 1 FROM graph_node_heads nh JOIN graph_nodes n ON n.project_id=nh.project_id AND n.id=nh.id AND n.revision=nh.revision
             WHERE nh.project_id=g.project_id AND nh.id=g.{col} AND {})",
            layer_filter("n.type")
        )
    };
    let ends = if layered {
        end("from_id") + &end("to_id")
    } else {
        String::new()
    };
    // A bare `g.id>` bound, not `:scan IS NULL OR`, so the index seeks past the batches already read.
    format!(
        "SELECT g.id FROM graph_edge_heads h JOIN graph_edges g ON g.project_id=h.project_id AND g.id=h.id AND g.revision=h.revision
         WHERE g.project_id=:pid AND (:ns IS NULL OR json_extract(g.properties,'$.contextNamespace')=:ns)
         AND g.id>coalesce(:scan,'') AND (:since IS NULL OR g.graph_revision>:since)
         AND (:inc OR g.lifecycle='active'){ends} ORDER BY g.id LIMIT {EDGE_PAGE_SIZE}"
    )
}

/// Rows of `list` are measured once; the size is the size of the other fields plus each list's
/// items and separating commas (what the serialized result would be).
fn total_size(rest: &Value, lists: &[&[usize]]) -> usize {
    bytes(rest)
        + lists
            .iter()
            .map(|l| l.iter().sum::<usize>() + l.len().saturating_sub(1))
            .sum::<usize>()
}

fn id_of(v: &Value) -> &str {
    v["id"].as_str().unwrap_or("")
}

fn in_list(col: &str, param: &str) -> String {
    format!("({param} IS NULL OR {col} IN (SELECT value FROM json_each({param})))")
}

fn layer_filter(type_col: &str) -> String {
    format!(
        "(:layers IS NULL OR {type_col} IN (SELECT type FROM graph_node_types WHERE layer IN (SELECT value FROM json_each(:layers))))"
    )
}

/// SQL: 1 for a node row (`alias`) that is not current context: inactive lifecycle, a closed status,
/// a `properties.expiresAt` timestamp in the past, or a `properties.deadEnd` tag. Otherwise 0.
pub(crate) fn demoted(alias: &str, ranked: bool) -> String {
    if !ranked {
        // An expression, not a column number, when used in ORDER BY.
        return "(0+0)".to_owned();
    }
    let closed = CLOSED_STATUSES.join("','");
    format!(
        "({alias}.lifecycle<>'active' OR coalesce({alias}.status IN ('{closed}'),0)
          OR coalesce(json_type({alias}.properties,'$.expiresAt')='text'
             AND (json_extract({alias}.properties,'$.expiresAt') GLOB '????-??-??T*Z'
               OR json_extract({alias}.properties,'$.expiresAt') GLOB '????-??-??T*[+-]??:??')
             AND julianday(json_extract({alias}.properties,'$.expiresAt'))<=julianday('now'),0)
          OR {})",
        dead_end(alias, "NULL")
    )
}

/// SQL: 1 for a node row (`alias`) tagged as a dead end that covers `path` (any, for `NULL`), else 0.
/// The key test keeps most rows out of the JSON parse in `dead_end()`.
pub(crate) fn dead_end(alias: &str, path: &str) -> String {
    format!(
        "(json_type({alias}.properties,'$.deadEnd') IS NOT NULL AND dead_end({alias}.properties,{path}))"
    )
}

/// A `nextCursor` that ends on a demoted node is `1:<uuid>`: it carries the rank it was issued
/// with, so the next page does not depend on the node's state at that later time, and reads nothing
/// about the cursor node. A current node's cursor stays the bare id (rank 0).
pub fn demoted_cursor(id: &str) -> String {
    format!("1:{id}")
}

/// The node id of a cursor (`<uuid>`, `0:<uuid>` or `1:<uuid>`) and its rank. Anything else comes
/// back whole, so the id check rejects it.
pub fn split_cursor(cursor: &str) -> (&str, i64) {
    match cursor.split_once(':') {
        Some(("0", id)) => (id, 0),
        Some(("1", id)) => (id, 1),
        _ => (cursor, 0),
    }
}

/// SQL: rows after (`:cdem`, `:cursor`) in (demoted, id) order.
fn after_cursor(alias: &str, ranked: bool) -> String {
    format!(
        "(:cursor IS NULL OR ({}, {alias}.id) > (:cdem, :cursor))",
        demoted(alias, ranked)
    )
}

fn has_docs(layers: Option<&[String]>) -> bool {
    layers.is_some_and(|l| l.iter().any(|x| x == "documents"))
}

impl<'a> Reader<'a> {
    pub fn new(conn: &'a Connection, project_id: &str, read_context: bool) -> GResult<Self> {
        Ok(Self {
            conn,
            pid: check_id(project_id)?,
            ctx: read_context,
        })
    }

    pub(crate) fn read<T>(
        &self,
        inactive: bool,
        f: impl FnOnce(&Session<'_>) -> GResult<T>,
    ) -> GResult<T> {
        in_read_tx(self.conn, || {
            if inactive && !self.ctx {
                return Err(GraphError::api(
                    403,
                    "forbidden",
                    "Inactive graph requires project membership",
                ));
            }
            let revision: i64 = self
                .conn
                .query_row(
                    "SELECT revision FROM graph_sequences WHERE project_id=?1",
                    [&self.pid],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            f(&Session {
                conn: self.conn,
                pid: self.pid.clone(),
                ctx: self.ctx,
                inc: inactive,
                revision,
            })
        })
    }

    pub fn project_id(&self) -> &str {
        &self.pid
    }

    /// `GET .../query` / `query_graph`.
    pub fn query_graph(&self, q: &GraphQuery) -> GResult<Value> {
        Ok(self.query_graph_ranked(q)?.0)
    }

    /// [`Self::query_graph`] plus the ids of the returned nodes that were ranked as demoted, for a
    /// caller that shortens the page and must issue its own `nextCursor`.
    pub fn query_graph_ranked(&self, q: &GraphQuery) -> GResult<(Value, HashSet<String>)> {
        // Naming a lifecycle that is not `active` asks for inactive nodes.
        let retired = q.lifecycles.iter().flatten().any(|l| l != "active");
        self.read(q.include_inactive || retired, |s| query(s, q))
    }

    /// Several nodes, each as [`Self::get_node`] returns it, in the order asked, from one snapshot.
    /// A repeated id is answered once.
    /// INV: an id that is unknown or not visible is listed in `notFound`; neither that nor a node
    /// too large for [`Self::get_node`] fails the others. The caller fits the answer to its budget.
    pub fn get_nodes(&self, node_ids: &[String], include_inactive: bool) -> GResult<Value> {
        let mut ids = Vec::with_capacity(node_ids.len());
        for id in node_ids {
            let id = check_id(id)?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        self.read(include_inactive, |s| {
            let (mut nodes, mut not_found) = (Vec::new(), Vec::new());
            for id in &ids {
                match visible_node(s, id)? {
                    Some(node) => nodes.push(node_entry(s, node, id, None)?),
                    None => not_found.push(Value::String(id.clone())),
                }
            }
            Ok(json!({"nodes": nodes, "notFound": not_found}))
        })
    }

    /// A node with its incident edges (`edge_cursor` pages the edges by id).
    pub fn get_node(
        &self,
        node_id: &str,
        edge_cursor: Option<&str>,
        include_inactive: bool,
    ) -> GResult<Value> {
        let node_id = check_id(node_id)?;
        let ecur = edge_cursor.map(check_id).transpose()?;
        self.read(include_inactive, |s| {
            let node = visible_node(s, &node_id)?
                .ok_or_else(|| GraphError::api(404, "not_found", "Node not found"))?;
            let out = node_entry(s, node, &node_id, ecur.as_deref())?;
            if bytes(&out) > 75000 {
                return Err(GraphError::api(
                    413,
                    "node_too_large",
                    "Node exceeds read budget",
                ));
            }
            Ok(out)
        })
    }

    /// Shortest path (breadth first, undirected) between two visible nodes.
    pub fn paths(&self, from: &str, to: &str, max_depth: i64) -> GResult<Value> {
        let (from, to) = (check_id(from)?, check_id(to)?);
        bound(max_depth, 0, 6)?;
        self.read(false, |s| {
            let both = list(Some(&[from.clone(), to.clone()]));
            let sql = graph_visibility(true, "1", "g.id IN (SELECT value FROM json_each(:ids))", "", false)
                + "SELECT id FROM n WHERE id IN (SELECT value FROM json_each(:ids))";
            let found = s.rows(&sql, vec![(":ids", both)], |r| Ok(r.get::<_, String>(0)?))?;
            let distinct: std::collections::HashSet<_> = found.into_iter().collect();
            if distinct.len() != if from == to { 1 } else { 2 } {
                return Err(GraphError::api(404, "not_found", "Node not found"));
            }
            let mut seen = std::collections::HashSet::from([from.clone()]);
            let mut parent: std::collections::HashMap<String, (String, Value)> = Default::default();
            let mut frontier = vec![from.clone()];
            let mut truncated = false;
            let mut d = 0;
            while d < max_depth && !seen.contains(&to) && !frontier.is_empty() {
                let ends = |a: &str| {
                    format!("({a}.from_id IN (SELECT value FROM json_each(:ids)) OR {a}.to_id IN (SELECT value FROM json_each(:ids))) AND (:after IS NULL OR {a}.id>:after)")
                };
                let sql = edge_base(true, ends, "g.id IN (SELECT value FROM json_each(:ids))")
                    + "SELECT * FROM e WHERE (from_id IN (SELECT value FROM json_each(:ids)) OR to_id IN (SELECT value FROM json_each(:ids))) AND (:after IS NULL OR id>:after) ORDER BY id LIMIT 601";
                let mut next = Vec::new();
                let mut after: Option<String> = None;
                loop {
                    let rows = s.rows(&sql, vec![(":ids", list(Some(&frontier))), (":after", opt_text(after.as_deref()))], edge_json)?;
                    let more = rows.len() > 600;
                    let mut capped = false;
                    for edge in rows.into_iter().take(600) {
                        after = Some(id_of(&edge).to_owned());
                        let (ef, et) = (edge["from"].as_str().unwrap_or("").to_owned(), edge["to"].as_str().unwrap_or("").to_owned());
                        let prev = if frontier.contains(&ef) { ef.clone() } else { et.clone() };
                        let other = if prev == ef { et } else { ef };
                        if !seen.contains(&other) {
                            if seen.len() >= 300 {
                                capped = true;
                                continue;
                            }
                            seen.insert(other.clone());
                            parent.insert(other.clone(), (prev, edge));
                            next.push(other);
                        }
                    }
                    truncated |= capped;
                    if !more || capped || seen.contains(&to) {
                        break;
                    }
                }
                frontier = next;
                d += 1;
            }
            let (mut path, mut edges) = (Vec::<Value>::new(), Vec::<Value>::new());
            if seen.contains(&to) {
                let mut at = to.clone();
                path.push(at.clone().into());
                while at != from {
                    let (p, e) = parent
                        .get(&at)
                        .ok_or_else(|| GraphError::api(500, "INVALID_PATH", "Invalid path state."))?;
                    edges.insert(0, e.clone());
                    at = p.clone();
                    path.insert(0, at.clone().into());
                }
            }
            let result = json!({"path": path, "edges": edges, "revision": s.revision, "truncated": truncated});
            if bytes(&result) > 75000 {
                return Ok(json!({"path": [], "edges": [], "revision": s.revision, "truncated": true}));
            }
            Ok(result)
        })
    }

    /// Heads changed after `revision`, paged over a fixed head snapshot.
    pub fn changed_since(
        &self,
        revision: i64,
        limit: i64,
        cursor: Option<&str>,
        layers: Option<&[String]>,
    ) -> GResult<Value> {
        bound(revision, 0, i64::MAX)?;
        bound(limit, 1, 300)?;
        let cursor = cursor.map(change_cursor).transpose()?;
        // Inactive revisions are part of a change feed (`$3` is true).
        self.read(true, |s| {
            if cursor.as_ref().is_some_and(|c| c.head != s.revision) {
                return Err(GraphError::api(409, "stale_cursor", "Graph changed; restart change scan"));
            }
            let offset = cursor.as_ref().map_or(0, |c| c.offset);
            let key = cursor.as_ref().and_then(|c| c.key.as_ref());
            let mut low = revision.saturating_add(1);
            let mut params = vec![(":rev", int(revision)), (":lim", int(limit + 1))];
            if let Some(k) = key {
                low = low.max(k.graph_revision);
                params.extend([
                    (":kgr", int(k.graph_revision)),
                    (":kkind", text(&k.kind)),
                    (":kid", text(&k.id)),
                    (":krev", int(k.revision)),
                ]);
            }
            params.push((":low", int(low)));
            params.push((":off", int(if key.is_some() { 0 } else { offset })));
            let sql = changes_sql(has_docs(layers), key.is_some());
            let rows = s.rows(
                &sql,
                params,
                |r| {
                    Ok(json!({
                        "kind": r.get::<_, String>("kind")?,
                        "id": r.get::<_, String>("id")?,
                        "revision": r.get::<_, i64>("revision")?,
                        "graphRevision": r.get::<_, i64>("graph_revision")?,
                        "lifecycle": r.get::<_, String>("lifecycle")?,
                    }))
                },
            )?;
            let truncated = rows.len() as i64 > limit;
            let changes: Vec<Value> = rows.into_iter().take(limit as usize).collect();
            let boundary: i64 = if s.ctx {
                s.conn
                    .query_row("SELECT boundary_revision FROM graph_code_retention WHERE project_id=?1", [&s.pid], |r| r.get(0))
                    .unwrap_or(0)
            } else {
                0
            };
            let n = changes.len() as i64;
            let next = change_cursor_after(s.revision, offset.saturating_add(n), changes.last());
            let mut out = json!({"changes": changes, "head": s.revision, "revision": s.revision, "truncated": truncated});
            if revision < boundary {
                out["retentionGap"] = json!({"boundaryRevision": boundary, "recover": "full_read"});
            }
            if truncated {
                out["nextCursor"] = next.into();
            }
            Ok(out)
        })
    }

    /// Recent contributions with the visible nodes and edges they wrote. `actor_id` is the calling
    /// principal: with project context it also sees its own contributions that changed nothing visible.
    pub fn activity(
        &self,
        actor_id: Option<&str>,
        limit: i64,
        layers: Option<&[String]>,
    ) -> GResult<Value> {
        bound(limit, 1, 100)?;
        self.read(false, |s| {
            struct Item {
                revision: i64,
                id: String,
                status: Option<String>,
                created_at: String,
                actor: String,
            }
            let mut out: Vec<Value> = Vec::new();
            let mut before: Option<(String, String)> = None;
            while out.len() < limit as usize {
                let batch = s.rows(
                    &format!(
                        "SELECT c.id, c.created_at FROM graph_contributions c WHERE c.project_id=:pid
                         AND (:bc IS NULL OR (c.created_at, c.id) < (:bc, :bid)) ORDER BY c.created_at DESC, c.id DESC LIMIT {ACTIVITY_BATCH_SIZE}"
                    ),
                    vec![
                        (":bc", opt_text(before.as_ref().map(|b| b.0.as_str()))),
                        (":bid", opt_text(before.as_ref().map(|b| b.1.as_str()))),
                    ],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )?;
                if batch.is_empty() {
                    break;
                }
                let ids: Vec<String> = batch.iter().map(|b| b.0.clone()).collect();
                let cands = "activity_nodes AS MATERIALIZED (SELECT g.id AS id, g.revision AS revision, g.contribution_id AS contribution_id FROM graph_nodes g
                       JOIN graph_node_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision
                       WHERE g.project_id=:pid AND g.contribution_id IN (SELECT value FROM json_each(:cids))),
                     activity_edges AS MATERIALIZED (SELECT g.id AS id, g.revision AS revision, g.contribution_id AS contribution_id, g.from_id AS from_id, g.to_id AS to_id FROM graph_edges g
                       JOIN graph_edge_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision
                       WHERE g.project_id=:pid AND g.contribution_id IN (SELECT value FROM json_each(:cids))), ";
                let base = graph_visibility(
                    has_docs(layers),
                    "g.id IN (SELECT id FROM activity_edges)",
                    "g.id IN (SELECT id FROM activity_nodes UNION SELECT from_id FROM activity_edges UNION SELECT to_id FROM activity_edges)",
                    cands,
                    false,
                );
                let cp = || vec![(":cids", list(Some(&ids)))];
                let nodes = s.rows(
                    &format!("{base}SELECT n.contribution_id AS cid, n.id AS id FROM n JOIN activity_nodes a ON a.id=n.id AND a.contribution_id=n.contribution_id ORDER BY n.id"),
                    cp(),
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )?;
                let edges = s.rows(
                    &format!("{base}SELECT contribution_id AS cid, id FROM e ORDER BY id"),
                    cp(),
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )?;
                let items = s.rows(
                    "SELECT c.id, c.graph_revision, c.created_at, json_extract(c.receipt,'$.status'), c.actor_id FROM graph_contributions c
                     WHERE c.project_id=:pid AND c.id IN (SELECT value FROM json_each(:cids)) ORDER BY c.created_at DESC, c.id DESC",
                    cp(),
                    |r| {
                        Ok(Item {
                            id: r.get(0)?,
                            revision: r.get(1)?,
                            created_at: r.get(2)?,
                            status: r.get(3)?,
                            actor: r.get(4)?,
                        })
                    },
                )?;
                for it in items {
                    let pick = |rows: &[(String, String)]| -> Vec<String> {
                        rows.iter().filter(|(c, _)| *c == it.id).map(|(_, i)| i.clone()).collect()
                    };
                    let (all_n, all_e) = (pick(&nodes), pick(&edges));
                    let own = s.ctx && actor_id.is_some_and(|a| a == it.actor);
                    if !(own || !all_n.is_empty() || !all_e.is_empty()) {
                        continue;
                    }
                    let truncated = all_n.len() > ACTIVITY_ID_CAP || all_e.len() > ACTIVITY_ID_CAP;
                    let node_ids: Vec<String> = all_n.into_iter().take(ACTIVITY_ID_CAP).collect();
                    let edge_ids: Vec<String> = all_e.into_iter().take(ACTIVITY_ID_CAP).collect();
                    let applied = it.status.as_deref() == Some("applied");
                    out.push(json!({
                        "revision": it.revision,
                        "contributionId": it.id,
                        "status": it.status,
                        "visibleChanges": node_ids.len() + edge_ids.len(),
                        "nodeIds": node_ids,
                        "edgeIds": edge_ids,
                        "truncated": truncated,
                        "createdAt": it.created_at,
                        "summary": if applied { "Structurally checked/applied graph contribution" } else { "Contribution returned with conflicts" },
                    }));
                }
                let last = batch.last().cloned();
                if batch.len() < ACTIVITY_BATCH_SIZE {
                    break;
                }
                before = last.map(|(id, at)| (at, id));
            }
            out.truncate(limit as usize);
            Ok(json!({"revision": s.revision, "items": out}))
        })
    }

    /// Edge heads in id order, paged first and filtered by visibility after (cost follows the page).
    // Mirrors the route's query-string parameters one to one, as the other readers do.
    #[allow(clippy::too_many_arguments)]
    pub fn query_edges(
        &self,
        namespace: Option<&str>,
        cursor: Option<&str>,
        limit: i64,
        include_inactive: bool,
        since: Option<i64>,
        layers: Option<&[String]>,
        skeleton: bool,
    ) -> GResult<Value> {
        bound(limit, 1, if skeleton { SKELETON_EDGE_LIMIT } else { 300 })?;
        let (budget, rounds) = if skeleton {
            (
                SKELETON_BUDGET,
                EDGE_PAGE_ROUNDS.max((limit as usize).div_ceil(EDGE_PAGE_SIZE) + 1),
            )
        } else {
            (READ_BUDGET, EDGE_PAGE_ROUNDS)
        };
        if let Some(s) = since {
            bound(s, 0, i64::MAX)?;
        }
        let cursor = cursor.map(check_id).transpose()?;
        self.read(include_inactive, |s| {
            let mut rows: Vec<Value> = Vec::new();
            let mut scanned = cursor.clone();
            let mut more = true;
            let mut round = 0;
            while more && rows.len() <= limit as usize && round < rounds {
                round += 1;
                let mut params = vec![
                    (":ns", opt_text(namespace)),
                    (":scan", opt_text(scanned.as_deref())),
                    (":since", opt_int(since)),
                ];
                if layers.is_some() {
                    params.push((":layers", list(layers)));
                }
                let page = s.rows(&edge_page_sql(layers.is_some()), params, |r| {
                    Ok(r.get::<_, String>(0)?)
                })?;
                more = page.len() == EDGE_PAGE_SIZE;
                let Some(last) = page.last().cloned() else {
                    break;
                };
                scanned = Some(last);
                let sql = edges_by_id(has_docs(layers)) + "SELECT * FROM e ORDER BY id";
                let found = s.rows(&sql, vec![(":ids", list(Some(&page)))], edge_json)?;
                // Project before sizing, so the budget measures what is sent.
                rows.extend(found.into_iter().map(|e| {
                    if skeleton {
                        project(e, &SKELETON_EDGE_KEYS)
                    } else {
                        e
                    }
                }));
            }
            let mut edges: Vec<Value> = Vec::new();
            let mut size = 200;
            for row in rows.iter().take(limit as usize) {
                let b = bytes(row);
                if size + b > budget {
                    break;
                }
                size += b;
                edges.push(row.clone());
            }
            if edges.is_empty() && !rows.is_empty() {
                return Err(GraphError::api(
                    413,
                    "edge_too_large",
                    "Edge exceeds read budget.",
                ));
            }
            let unscanned = more && rows.len() <= limit as usize;
            let truncated = rows.len() > edges.len() || unscanned;
            let next = if edges.len() < rows.len() {
                edges.last().map(|e| id_of(e).to_owned())
            } else {
                scanned
            };
            let mut out = json!({"edges": edges, "revision": s.revision, "truncated": truncated});
            if let (true, Some(n)) = (truncated, next.filter(|n| !n.is_empty())) {
                out["nextCursor"] = n.into();
            }
            Ok(out)
        })
    }

    /// Document-view page of node types, latest first by (created_at, id) keyset.
    pub fn view_page(&self, types: &[&str], cursor: Option<&str>) -> GResult<Value> {
        let cursor = cursor.map(check_id).transpose()?;
        let types: Vec<String> = types.iter().map(|t| (*t).to_owned()).collect();
        self.read(false, |s| {
            let sql = graph_visibility(true, "1", "g.type IN (SELECT value FROM json_each(:types)) OR g.id=:cursor", "", false)
                + "SELECT * FROM n WHERE type IN (SELECT value FROM json_each(:types)) AND
                   (:cursor IS NULL OR (created_at, id) < (SELECT created_at, id FROM n WHERE id=:cursor))
                   ORDER BY created_at DESC, id DESC LIMIT 101";
            let rows = s.rows(&sql, vec![(":types", list(Some(&types))), (":cursor", opt_text(cursor.as_deref()))], node_json)?;
            let mut nodes: Vec<Value> = Vec::new();
            let mut size = 200;
            for n in rows.iter().take(100) {
                let b = bytes(n);
                if size + b > 50000 {
                    break;
                }
                size += b;
                nodes.push(n.clone());
            }
            // Trailing nodes are dropped until their edges fit, so the cursor cannot skip an edge.
            let mut nsz: Vec<usize> = nodes.iter().map(bytes).collect();
            let mut ids: Vec<String>;
            let mut all;
            loop {
                ids = nodes.iter().map(|n| id_of(n).to_owned()).collect();
                all = s.edges(&ids, None, "both", None, true, true)?;
                if all.len() <= 600 || nodes.len() <= 1 {
                    break;
                }
                nodes.truncate(nodes.len() / 2);
                nsz.truncate(nodes.len());
            }
            let shell = json!({"nodes": [], "edges": [], "revision": s.revision, "truncated": false});
            let mut esz: Vec<usize> = all.iter().map(bytes).collect();
            while nodes.len() > 1 && total_size(&shell, &[&nsz, &esz]) > READ_BUDGET {
                nodes.pop();
                nsz.pop();
                ids.pop();
                let kept: HashSet<&str> = ids.iter().map(String::as_str).collect();
                all.retain(|e| on_page(&kept, e, true));
                esz = all.iter().map(bytes).collect();
            }
            let mut result = json!({"nodes": nodes, "edges": [], "revision": s.revision, "truncated": rows.len() > nodes.len() || all.len() > 600});
            let mut cut = all.len() > 600;
            for edge in all.iter().take(600) {
                if bytes(&result) + bytes(edge) > READ_BUDGET {
                    result["truncated"] = true.into();
                    cut = true;
                    break;
                }
                if let Some(a) = result["edges"].as_array_mut() {
                    a.push(edge.clone());
                }
            }
            // Only a lone node can lose edges here; the field itself has to fit too.
            if let (true, [only]) = (cut, ids.as_slice()) {
                result["incompleteEdges"] = json!([only]);
                while bytes(&result) > READ_BUDGET {
                    if result["edges"].as_array_mut().and_then(Vec::pop).is_none() {
                        break;
                    }
                }
            }
            if nodes.is_empty() && !rows.is_empty() {
                return Err(GraphError::api(413, "node_too_large", "Node exceeds view budget"));
            }
            if result["truncated"] == true {
                if let Some(last) = ids.last() {
                    result["nextCursor"] = last.clone().into();
                }
            }
            Ok(result)
        })
    }
}

/// The head of one node, when the reader may see it.
fn visible_node(s: &Session<'_>, node_id: &str) -> GResult<Option<Value>> {
    let sql =
        graph_visibility(true, "1", "g.id=:nodeid", "", false) + "SELECT * FROM n WHERE id=:nodeid";
    let rows = s.rows(&sql, vec![(":nodeid", text(node_id))], node_json)?;
    Ok(rows.into_iter().next())
}

/// `node` with a page of its incident edges, as `get_node` answers.
fn node_entry(s: &Session<'_>, node: Value, node_id: &str, ecur: Option<&str>) -> GResult<Value> {
    let extra = vec![(":nodeid", text(node_id)), (":ecur", opt_text(ecur))];
    let rows = s.edges_among(&node_edge_ids_sql(), extra, true, 301)?;
    let truncated = rows.len() > 300;
    let mut edges: Vec<Value> = rows.into_iter().take(300).collect();
    let mut sizes: Vec<usize> = edges.iter().map(bytes).collect();
    let mut truncated_now = truncated;
    let rest = |t: bool| json!({"node": node, "edges": [], "truncated": t});
    while total_size(&rest(truncated_now), &[&sizes]) > READ_BUDGET && !edges.is_empty() {
        edges.pop();
        sizes.pop();
        truncated_now = true;
    }
    let mut out = Map::new();
    out.insert("node".into(), node);
    let last = edges.last().map(|e| id_of(e).to_owned());
    out.insert("edges".into(), Value::Array(edges));
    out.insert("truncated".into(), truncated_now.into());
    if let (true, Some(l)) = (truncated_now, last) {
        out.insert("nextEdgeCursor".into(), l.into());
    }
    Ok(Value::Object(out))
}

fn query(s: &Session<'_>, q: &GraphQuery) -> GResult<(Value, HashSet<String>)> {
    let (default_limit, max_limit, budget) = if q.skeleton {
        (500, SKELETON_LIMIT, SKELETON_BUDGET)
    } else {
        (100, 300, READ_BUDGET)
    };
    let limit = bound(q.limit.unwrap_or(default_limit), 1, max_limit)?;
    if q.skeleton && q.incident_edges {
        return Err(GraphError::api(
            400,
            "invalid_query",
            "skeleton pages carry no edges; page them with the edges read",
        ));
    }
    let depth = bound(q.depth.unwrap_or(0), 0, 2)?;
    let (cursor, cursor_rank) = q.cursor.as_deref().map(split_cursor).unzip();
    let cursor = cursor.map(check_id).transpose()?;
    // Skeleton pages are unranked.
    let cursor_rank = cursor_rank.filter(|_| !q.skeleton).unwrap_or(0);
    let node_id = q.node_id.as_deref().map(check_id).transpose()?;
    let since = q.since.map(|v| bound(v, 0, i64::MAX)).transpose()?;
    let text_q = q.text.as_deref().filter(|t| !t.is_empty());
    if since.is_some() && (text_q.is_some() || depth > 0) {
        return Err(GraphError::api(
            400,
            "invalid_since",
            "since cannot combine with text or depth",
        ));
    }
    let direction = q.direction.as_deref().unwrap_or("both");
    if !["in", "out", "both"].contains(&direction) {
        return Err(GraphError::api(
            400,
            "invalid_direction",
            "Invalid direction",
        ));
    }
    if text_q.is_some_and(|t| t.encode_utf16().count() > 1000) {
        return Err(GraphError::api(400, "invalid_search", "Search too long"));
    }
    // Nothing was written after `since`: the page is empty, and one index probe says so.
    if let Some(v) = since {
        let written = s.rows(WRITTEN_SINCE, vec![(":since", int(v))], |_| Ok(()))?;
        if written.is_empty() {
            let out = json!({"nodes": [], "edges": [], "revision": s.revision, "readContext": s.ctx, "truncated": false});
            return Ok((out, HashSet::new()));
        }
    }
    let neighbourhood = depth > 0;
    let docs = has_docs(q.layers.as_deref());

    let fts: Option<FtsQuery> = text_q.map(search::build);
    let mut p: Params = vec![
        (":types", list(q.types.as_deref())),
        (":layers", list(q.layers.as_deref())),
        (":statuses", list(q.statuses.as_deref())),
        (":lifecycles", list(q.lifecycles.as_deref())),
        // Edges follow `include_inactive` alone: a lifecycle filter only chooses nodes.
        (":einc", flag(q.include_inactive)),
        (":derivs", list(q.derivations.as_deref())),
        (":ckey", opt_text(q.client_key.as_deref())),
        (":ns", opt_text(q.namespace.as_deref())),
        (":nodeid", opt_text(node_id.as_deref())),
        (":cursor", opt_text(cursor.as_deref())),
        (":cdem", int(cursor_rank)),
        (":since", opt_int(since)),
        (":lim", int(limit + 1)),
        (":depth", int(depth)),
        (":dir", text(direction)),
        (":rels", list(q.relations.as_deref())),
        (":text", opt_text(text_q)),
    ];
    if let Some(f) = &fts {
        p.push((
            ":wq",
            match &f.strict {
                Strict::Expr(e) => text(e),
                _ => Sql::Null,
            },
        ));
        p.push((
            ":negs",
            match &f.strict {
                Strict::NegationOnly(e) => text(e),
                _ => Sql::Null,
            },
        ));
        p.push((":aq", opt_text(f.any.as_deref())));
        p.push((":nq", opt_text(f.not.as_deref())));
        p.push((":triq", opt_text(f.tri.as_deref())));
    }
    let filters = |type_col: &str, layer_col: &str, with_ckey: bool| {
        let mut f = format!(
            "{} AND {} AND {} AND {} AND {} AND (:ns IS NULL OR namespace=:ns)",
            in_list(type_col, ":types"),
            in_list(layer_col, ":layers"),
            in_list("status", ":statuses"),
            in_list("derivation", ":derivs"),
            in_list("lifecycle", ":lifecycles"),
        );
        if with_ckey {
            f.push_str(" AND (:ckey IS NULL OR client_key=:ckey)");
        }
        f
    };

    // With `since` the planner seeks the changed revisions; else old revisions are never visited.
    let node_from = if since.is_some() {
        NODE_HEADS
    } else {
        NODES_BY_HEAD
    };
    let visibility = |edges: &str, nodes: &str, recursive| {
        visibility_over(node_from, EDGE_HEADS, docs, edges, nodes, "", recursive)
    };

    // Current nodes come first; skeleton pages (whole-graph views) keep plain id order.
    let ranked = !q.skeleton;
    let sql = if neighbourhood {
        let base = visibility("1", "1", true);
        let seed_text = fts.as_ref().map_or("1".to_owned(), search::strict_match);
        let seed_filters = format!(
            "{} AND (:ckey IS NULL OR client_key=:ckey)",
            filters("type", "layer", false)
        );
        format!(
            "{base}, seed_candidates AS (SELECT id FROM n WHERE (:nodeid IS NOT NULL AND id=:nodeid)
               OR (:nodeid IS NULL AND {seed_text} AND {seed_filters}) ORDER BY {}, id LIMIT 101),
             seeds AS (SELECT id FROM seed_candidates LIMIT 100),
             walk(id, depth) AS (SELECT id, 0 FROM seeds UNION
               SELECT CASE WHEN e.from_id=w.id THEN e.to_id ELSE e.from_id END, w.depth+1
               FROM walk w JOIN e ON ((:dir<>'in' AND e.from_id=w.id) OR (:dir<>'out' AND e.to_id=w.id))
               WHERE w.depth<:depth AND (:einc OR e.lifecycle='active') AND (:rels IS NULL OR e.type IN (SELECT value FROM json_each(:rels))))
             SELECT *, (SELECT count(*) FROM seed_candidates)>100 AS seeds_truncated, {} AS demoted FROM n
             WHERE 1 AND {} AND id IN (SELECT id FROM walk) AND {}
             ORDER BY {}, id LIMIT :lim",
            demoted("n", ranked),
            demoted("n", ranked),
            filters("type", "layer", false),
            after_cursor("n", ranked),
            demoted("n", ranked)
        )
    } else {
        let mut nf = format!(
            "{} AND {} AND {} AND {} AND {} AND (:ckey IS NULL OR g.client_key=:ckey) AND (:ns IS NULL OR g.namespace=:ns) AND (:nodeid IS NULL OR g.id=:nodeid)",
            in_list("g.type", ":types"),
            layer_filter("g.type"),
            in_list("g.status", ":statuses"),
            in_list("g.derivation", ":derivs"),
            in_list("g.lifecycle", ":lifecycles"),
        );
        let lean = q.skeleton && text_q.is_none() && since.is_none();
        if text_q.is_none() && !lean {
            nf.push_str(&format!(
                " AND {} AND (:since IS NULL OR g.graph_revision>:since)",
                after_cursor("g", ranked)
            ));
        }
        // A text read ranks narrow rows and builds its own CTEs.
        let base = || visibility("1", &nf, false);
        match &fts {
            Some(f) => {
                search::ranked_page_sql(docs, &nf, f, cursor.is_some(), &demoted("g", ranked))
            }
            None if lean => skeleton_sql(docs, &nf),
            None => format!(
                "{}SELECT *, 0 AS seeds_truncated, {} AS demoted FROM n WHERE {} AND (:nodeid IS NULL OR id=:nodeid)
                 AND {} AND (:since IS NULL OR graph_revision>:since) ORDER BY {}, id LIMIT :lim",
                base(),
                demoted("n", ranked),
                filters("type", "layer", true),
                after_cursor("n", ranked),
                demoted("n", ranked)
            ),
        }
    };

    let mut seeds_truncated = false;
    let mut demoted_ids = HashSet::new();
    let mut rows: Vec<Value> = s.rows(&sql, p, |r| {
        if r.as_ref().column_names().any(|c| c == "seeds_truncated") {
            seeds_truncated |= r.get::<_, i64>("seeds_truncated")? != 0;
        }
        let node = node_json(r)?;
        if r.get::<_, i64>("demoted")? != 0 {
            demoted_ids.insert(id_of(&node).to_owned());
        }
        Ok(node)
    })?;
    let truncated = rows.len() as i64 > limit;
    let row_count = rows.len();
    rows.truncate(limit as usize);
    if q.skeleton {
        rows = rows
            .into_iter()
            .map(|n| project(n, &SKELETON_NODE_KEYS))
            .collect();
    }
    let mut nodes = rows;
    let frontier = node_id
        .as_ref()
        .filter(|_| depth == 0)
        .map(|n| vec![n.clone()]);
    let notice = seeds_truncated.then_some("Search seed limit reached; narrow the query.");
    let mut incomplete: Option<String> = None;
    let rest = |t: bool, incomplete: Option<&str>| {
        let mut m = json!({"nodes": [], "edges": [], "revision": s.revision, "readContext": s.ctx, "truncated": t});
        if let Some(n) = notice {
            m["notice"] = n.into();
        }
        if let Some(id) = incomplete {
            m["incompleteEdges"] = json!([id]);
        }
        m
    };
    let mut truncated_now = truncated || seeds_truncated;
    let mut nsz: Vec<usize> = nodes.iter().map(bytes).collect();
    let mut all = Vec::new();
    if !q.skeleton {
        // Incident reads cut nodes before edges, so the edge cap applies only to nodes on the page.
        while q.incident_edges && nodes.len() > 1 && total_size(&rest(true, None), &[&nsz]) > budget
        {
            truncated_now = true;
            nodes.pop();
            nsz.pop();
        }
        loop {
            let ids: Vec<String> = nodes.iter().map(|n| id_of(n).to_owned()).collect();
            all = s.edges(
                &ids,
                q.relations.as_deref(),
                direction,
                frontier.as_deref(),
                q.incident_edges,
                docs,
            )?;
            if !q.include_inactive {
                all.retain(|e| e["lifecycle"] == "active");
            }
            if !q.incident_edges || all.len() <= 600 || nodes.len() <= 1 {
                break;
            }
            truncated_now = true;
            nodes.truncate(nodes.len() / 2);
            nsz.truncate(nodes.len());
        }
    }
    if all.len() > 600 {
        truncated_now = true;
        if q.incident_edges {
            incomplete = nodes.first().map(|n| id_of(n).to_owned());
        }
    }
    let mut edges: Vec<Value> = all.into_iter().take(600).collect();
    let mut esz: Vec<usize> = edges.iter().map(bytes).collect();
    while total_size(&rest(truncated_now, incomplete.as_deref()), &[&nsz, &esz]) > budget
        && (!edges.is_empty() || !nodes.is_empty())
    {
        truncated_now = true;
        if q.incident_edges && nodes.len() > 1 {
            nodes.pop();
            nsz.pop();
            let kept: std::collections::HashSet<&str> = nodes.iter().map(id_of).collect();
            let keep: Vec<bool> = edges
                .iter()
                .map(|e| on_page(&kept, e, q.incident_edges))
                .collect();
            let mut it = keep.iter();
            edges.retain(|_| *it.next().unwrap_or(&false));
            let mut it = keep.iter();
            esz.retain(|_| *it.next().unwrap_or(&false));
        } else if !edges.is_empty() {
            edges.pop();
            esz.pop();
            if q.incident_edges {
                incomplete = nodes.first().map(|n| id_of(n).to_owned());
            }
        } else {
            nodes.pop();
            nsz.pop();
        }
    }
    if nodes.is_empty() && row_count > 0 {
        return Err(GraphError::api(
            413,
            "node_too_large",
            "Node exceeds read budget",
        ));
    }
    let kept: std::collections::HashSet<&str> = nodes.iter().map(id_of).collect();
    edges.retain(|e| on_page(&kept, e, q.incident_edges));
    let next = (truncated_now && !nodes.is_empty()).then(|| {
        let last = id_of(&nodes[row_count.min(nodes.len()).min(limit as usize) - 1]);
        if demoted_ids.contains(last) {
            demoted_cursor(last)
        } else {
            last.to_owned()
        }
    });
    let mut out = rest(truncated_now, incomplete.as_deref());
    out["nodes"] = Value::Array(nodes);
    out["edges"] = Value::Array(edges);
    if let Some(n) = next {
        out["nextCursor"] = n.into();
    }
    Ok((out, demoted_ids))
}

/// Whether `e` belongs on a page of `kept` nodes: one end is enough with `incident`, else both.
fn on_page(kept: &HashSet<&str>, e: &Value, incident: bool) -> bool {
    let has = |k: &str| kept.contains(e[k].as_str().unwrap_or(""));
    if incident {
        has("from") || has("to")
    } else {
        has("from") && has("to")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{migrate::migrate, Db};

    #[test]
    fn an_edge_batch_starts_at_its_cursor() {
        let db = Db::open_in_memory().unwrap();
        migrate(&db).unwrap();
        let conn = db.writer();
        for layered in [false, true] {
            let plan = plan(&conn, &edge_page_sql(layered));
            assert!(
                plan.iter().any(|s| s.contains("(project_id=? AND id>?)")),
                "{plan:#?}"
            );
            assert!(
                !plan.iter().any(|s| s.contains("TEMP B-TREE")
                    || s.starts_with("SCAN nh")
                    || s.starts_with("SCAN n ")),
                "{plan:#?}"
            );
        }
    }

    fn plan(conn: &Connection, sql: &str) -> Vec<String> {
        let sql = format!("EXPLAIN QUERY PLAN {sql}");
        let mut stmt = conn.prepare(&sql).unwrap();
        // The plan does not depend on the bound values.
        for i in 1..=stmt.parameter_count() {
            stmt.raw_bind_parameter(i, "x").unwrap();
        }
        let mut rows = stmt.raw_query();
        let mut plan = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            plan.push(row.get::<_, String>(3).unwrap());
        }
        plan
    }
}

#[cfg(test)]
#[path = "../../tests/oracle/graph_reads.rs"]
mod oracle;
