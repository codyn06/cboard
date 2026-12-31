//! `submit_contribution`: the only writer of graph rows (packages/graph contributions.ts). One
//! `BEGIN IMMEDIATE` transaction per call replaces SERIALIZABLE + advisory lock: it validates the
//! whole batch, applies nothing when any conflict is found, and records the receipt either way
//! (so a replay returns it). Authorization (member role, scopes, publish right) is decided by the
//! caller and passed in [`Contributor`].

use super::*;
use crate::Db;
use cboard_core::{
    graph::{
        contribution::{
            layer, parse_contribution, Contribution, EdgeRevision, NodeInput, Props, Revision,
        },
        dead_end,
        documents::{
            document_page_problems, is_uuid_shape, parse_citations, uncited_paragraphs, MAX_PAGES,
        },
        registry::{
            is_knowledge_type, status_in_vocabulary, vocabulary, BODY_LIMIT,
            DOCUMENT_PAGE_BODY_LIMIT,
        },
    },
    seams::IdGen,
    text::{each_trigram, jaccard, norm_title, norm_title_into, trigrams, Trigram, TRIGRAMS},
    time::Timestamp,
};
use serde_json::{json, Map};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const MAX_BYTES: usize = 200_000;
const MAX_ITEMS: usize = 200;
/// `PROBABLE_DUPLICATE` (contributions.ts:62): the only similarity constant of duplicate detection.
const PROBABLE_DUPLICATE: f64 = 0.88;

/// The caller's authority over one project, already decided by the access layer.
pub struct Contributor<'a> {
    pub project_id: &'a str,
    /// The agent principal id (stored as `created_by`/`actor_id`).
    pub actor_id: &'a str,
    /// Scopes of the agent's grant (`graph:contribute`, `graph:context`).
    pub scopes: &'a [String],
    /// The `graph.publish` decision for this principal (editor or higher and `graph:contribute`).
    pub can_publish: bool,
}

#[derive(Clone)]
struct Cur {
    id: String,
    revision: i64,
    ty: String,
    title: String,
    body: String,
    status: Option<String>,
    aliases: Vec<String>,
    properties: Props,
    derivation: String,
    lifecycle: String,
    namespace: String,
    client_key: Option<String>,
    merged_into: Option<String>,
    reason: Option<String>,
}

struct CurEdge {
    id: String,
    revision: i64,
    ty: String,
    from_id: String,
    to_id: String,
    properties: Props,
    derivation: String,
    lifecycle: String,
    reason: Option<String>,
}

fn conflict(code: &str, message: &str, item: Option<usize>) -> Value {
    let mut m = Map::new();
    m.insert("code".into(), code.into());
    m.insert("message".into(), message.into());
    if let Some(i) = item {
        m.insert("item".into(), i.into());
    }
    Value::Object(m)
}

fn warning(code: &str, message: String, field: &str, item: usize) -> Value {
    json!({"code": code, "message": message, "field": field, "item": item})
}

fn digest(raw: &Value) -> String {
    // serde_json maps are ordered by key, so the compact text is the canonical sorted form.
    Sha256::digest(raw.to_string().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn returned(id: &str, conflicts: Vec<Value>, head: i64) -> Value {
    json!({"contributionId": id, "status": "returned", "conflicts": conflicts, "warnings": [],
           "nodeIds": [], "edgeIds": [], "graphRevision": head})
}

/// Receipts stored before warnings existed have no `warnings` key.
fn stored(mut receipt: Value) -> Value {
    if receipt.get("warnings").is_none() {
        receipt["warnings"] = json!([]);
    }
    receipt
}

fn props_of(s: &str) -> GResult<Props> {
    match serde_json::from_str::<Value>(s) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(GraphError::api(
            500,
            "INVALID_STATE",
            "Stored properties are not an object.",
        )),
    }
}

fn load_heads(conn: &Connection, pid: &str, ids: &[String]) -> GResult<Vec<Cur>> {
    query_all(
        conn,
        "SELECT n.id, n.revision, n.type, n.title, n.body, n.status, n.aliases, n.properties, n.derivation, n.lifecycle,
                n.namespace, n.client_key, n.merged_into, n.reason
         FROM graph_node_heads h JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
         WHERE h.project_id=:pid AND h.id IN (SELECT value FROM json_each(:ids))",
        &vec![(":pid", text(pid)), (":ids", list(Some(ids)))],
        |r| {
            let aliases: Vec<String> = serde_json::from_str(&r.get::<_, String>(6)?)
                .map_err(|e| GraphError::api(500, "INVALID_STATE", e.to_string()))?;
            Ok(Cur {
                id: r.get(0)?,
                revision: r.get(1)?,
                ty: r.get(2)?,
                title: r.get(3)?,
                body: r.get(4)?,
                status: r.get(5)?,
                aliases,
                properties: props_of(&r.get::<_, String>(7)?)?,
                derivation: r.get(8)?,
                lifecycle: r.get(9)?,
                namespace: r.get(10)?,
                client_key: r.get(11)?,
                merged_into: r.get(12)?,
                reason: r.get(13)?,
            })
        },
    )
}

fn load_edge_heads(
    conn: &Connection,
    pid: &str,
    ids: &[String],
    by_node: bool,
    active_only: bool,
) -> GResult<Vec<CurEdge>> {
    let cond = if by_node {
        "h.id IN (SELECT id FROM graph_edges WHERE project_id=:pid AND from_id IN (SELECT value FROM json_each(:ids))
                  UNION SELECT id FROM graph_edges WHERE project_id=:pid AND to_id IN (SELECT value FROM json_each(:ids)))
         AND (e.from_id IN (SELECT value FROM json_each(:ids)) OR e.to_id IN (SELECT value FROM json_each(:ids)))"
    } else {
        "e.id IN (SELECT value FROM json_each(:ids))"
    };
    let active = if active_only {
        "AND e.lifecycle='active'"
    } else {
        ""
    };
    query_all(
        conn,
        &format!(
            "SELECT e.id, e.revision, e.type, e.from_id, e.to_id, e.properties, e.derivation, e.lifecycle, e.reason
             FROM graph_edge_heads h JOIN graph_edges e ON e.project_id=h.project_id AND e.id=h.id AND e.revision=h.revision
             WHERE e.project_id=:pid AND {cond} {active}"
        ),
        &vec![(":pid", text(pid)), (":ids", list(Some(ids)))],
        |r| {
            Ok(CurEdge {
                id: r.get(0)?,
                revision: r.get(1)?,
                ty: r.get(2)?,
                from_id: r.get(3)?,
                to_id: r.get(4)?,
                properties: props_of(&r.get::<_, String>(5)?)?,
                derivation: r.get(6)?,
                lifecycle: r.get(7)?,
                reason: r.get(8)?,
            })
        },
    )
}

fn dedup(v: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

fn js_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => "undefined".to_owned(),
    }
}

/// A node's type, normalized names and title trigrams, computed once for all its comparisons.
struct Names<'a> {
    ty: &'a str,
    /// Normalized title, then normalized aliases.
    names: Vec<String>,
    trigrams: Vec<Trigram>,
    /// The same trigrams as a bit map.
    has: Vec<u64>,
}

impl<'a> Names<'a> {
    fn new(ty: &'a str, title: &str, aliases: &[String]) -> Self {
        let title = norm_title(title);
        let trigrams = trigrams(&title);
        let mut has = vec![0; TRIGRAMS.div_ceil(64)];
        for t in &trigrams {
            has[usize::from(*t) / 64] |= 1 << (t % 64);
        }
        let names = std::iter::once(title)
            .chain(aliases.iter().map(|a| norm_title(a)))
            .collect();
        Self {
            ty,
            names,
            trigrams,
            has,
        }
    }

    /// Probable duplicates: same type, and a shared name or similar titles.
    fn duplicates(&self, other: &Self) -> bool {
        self.ty == other.ty
            && (self.names.iter().any(|n| other.names.contains(n)) || self.similar(&other.trigrams))
    }

    /// Whether a title with these trigrams (no repeats) reaches `PROBABLE_DUPLICATE`.
    fn similar(&self, title: &[Trigram]) -> bool {
        let (a, b) = (self.trigrams.len(), title.len());
        // Jaccard ≤ min/max of the set sizes, so titles of very different lengths need no count.
        if 100 * a.min(b) < 88 * a.max(b) {
            return false;
        }
        let shared: u64 = title
            .iter()
            .map(|t| self.has[usize::from(*t) / 64] >> (t % 64) & 1)
            .sum();
        jaccard(shared as usize, a, b) >= PROBABLE_DUPLICATE
    }
}

struct Run<'a> {
    conn: &'a Connection,
    pid: &'a str,
    scopes: &'a [String],
    conflicts: Vec<Value>,
    refs: HashMap<String, String>,
    projected: HashMap<String, Cur>,
}

impl Run<'_> {
    fn resolve(&self, id: &str) -> String {
        self.refs
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_ascii_lowercase())
    }

    fn push(&mut self, code: &str, message: &str, item: Option<usize>) {
        self.conflicts.push(conflict(code, message, item));
    }

    fn has_scope(&self, s: &str) -> bool {
        self.scopes.iter().any(|x| x == s)
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_node(
        &mut self,
        ty: &str,
        body: &str,
        props: &Props,
        record_bytes: usize,
        item: usize,
        duplicated: bool,
    ) {
        let page = ty == "document_page";
        if record_bytes > if page { 40_000 } else { 32_000 } {
            self.push(
                "SIZE_LIMIT",
                "Node exceeds the complete record budget.",
                Some(item),
            );
        }
        if !self.has_scope("graph:contribute")
            && (layer(ty) != "project_context" || !self.has_scope("graph:context"))
        {
            self.push(
                "SCOPE_DENIED",
                "Contribution includes content outside the grant.",
                Some(item),
            );
        }
        if body.len()
            > if page {
                DOCUMENT_PAGE_BODY_LIMIT
            } else {
                BODY_LIMIT
            }
            || Value::Object(props.clone()).to_string().len() > 8192
        {
            self.push(
                "SIZE_LIMIT",
                "Node content exceeds its byte limit.",
                Some(item),
            );
        }
        if duplicated {
            self.push(
                "DUPLICATE_ENTITY",
                "A probable duplicate exists; query authorized graph content before resubmitting.",
                Some(item),
            );
        }
    }

    fn validate_edge_scope(&mut self, from_ty: &str, to_ty: &str, item: usize) {
        if !self.has_scope("graph:contribute")
            && (layer(from_ty) != "project_context" || layer(to_ty) != "project_context")
        {
            self.push(
                "SCOPE_DENIED",
                "Relationship outside extractor scope.",
                Some(item),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_edge(
        &mut self,
        ty: &str,
        from: &str,
        to: &str,
        props: &Props,
        raw_from: &str,
        raw_to: &str,
        item: usize,
    ) {
        let (f, t) = (
            self.projected.get(&self.resolve(from)).cloned(),
            self.projected.get(&self.resolve(to)).cloned(),
        );
        let (Some(f), Some(t)) = (f, t) else {
            self.push(
                "INVALID_RELATION",
                "Relationship endpoint unavailable.",
                Some(item),
            );
            return;
        };
        self.validate_edge_scope(&f.ty, &t.ty, item);
        if ty == "tests"
            && !(f.ty == "acceptance_criterion" && ["task", "requirement"].contains(&t.ty.as_str()))
        {
            self.push(
                "INVALID_RELATION",
                "tests requires criterion → task/requirement.",
                Some(item),
            );
        }
        let non_empty = |k: &str| {
            props
                .get(k)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        };
        if ty == "amends"
            && !(f.ty == "decision"
                && t.ty == "decision"
                && non_empty("scope")
                && non_empty("rationale"))
        {
            self.push(
                "INVALID_RELATION",
                "amends requires decisions, scope and rationale.",
                Some(item),
            );
        }
        if ty == "calls" && (f.ty != "symbol" || t.ty != "symbol") {
            self.push(
                "INVALID_RELATION",
                "calls requires symbol endpoints.",
                Some(item),
            );
        }
        if ty == "supersedes"
            && ["status_update", "handoff_note"].contains(&f.ty.as_str())
            && f.ty != t.ty
        {
            self.push(
                "INVALID_RELATION",
                "Status/handoff supersession must keep the same type.",
                Some(item),
            );
        }
        if t.ty == "document_page" && !(ty == "part_of" && f.ty == "document_page") {
            self.push(
                "INVALID_RELATION",
                "Only a document page may be part_of another page; nothing else may point at a page.",
                Some(item),
            );
        }
        if raw_from == raw_to || self.resolve(from) == self.resolve(to) {
            self.push(
                "INVALID_RELATION",
                "Self relationships are not allowed.",
                Some(item),
            );
        }
    }
}

fn node_record_bytes(n: &NodeInput) -> usize {
    let mut m = Map::new();
    m.insert("type".into(), n.node_type.clone().into());
    m.insert("title".into(), n.title.clone().into());
    m.insert("body".into(), n.body.clone().into());
    m.insert("aliases".into(), n.aliases.clone().into());
    m.insert("properties".into(), Value::Object(n.properties.clone()));
    m.insert("provenance".into(), n.provenance.clone().into());
    m.insert("derivation".into(), n.derivation.clone().into());
    m.insert("namespace".into(), n.namespace.clone().into());
    if let Some(s) = &n.status {
        m.insert("status".into(), s.clone().into());
    }
    if let Some(s) = &n.client_key {
        m.insert("clientKey".into(), s.clone().into());
    }
    if let Some(s) = &n.r#ref {
        m.insert("ref".into(), s.clone().into());
    }
    Value::Object(m).to_string().len()
}

// shortcut: the record budget of a revised node counts the fields of the stored head (no DB-only
// metadata such as created_at); upgrade if an exact byte parity with Node ever matters.
fn cur_record_bytes(c: &Cur, provenance: &[Value]) -> usize {
    json!({"id": c.id, "revision": c.revision, "type": c.ty, "title": c.title, "body": c.body, "status": c.status,
           "aliases": c.aliases, "properties": c.properties, "derivation": c.derivation, "lifecycle": c.lifecycle,
           "namespace": c.namespace, "client_key": c.client_key, "merged_into": c.merged_into, "reason": c.reason,
           "provenance": provenance})
    .to_string()
    .len()
}

struct Probe {
    key: String,
    ty: String,
    title: String,
    aliases: Vec<String>,
    id: String,
}

struct NodeWrite<'a> {
    ty: &'a str,
    title: &'a str,
    body: &'a str,
    aliases: &'a [String],
    status: Option<&'a str>,
    namespace: &'a str,
    client_key: Option<&'a str>,
    properties: &'a Props,
    derivation: &'a str,
    provenance: &'a [Value],
    lifecycle: &'a str,
    reason: Option<&'a str>,
    merged_into: Option<&'a str>,
}

struct EdgeWrite<'a> {
    ty: &'a str,
    from: &'a str,
    to: &'a str,
    properties: &'a Props,
    derivation: &'a str,
    provenance: &'a [Value],
    lifecycle: &'a str,
    reason: Option<&'a str>,
}

struct Stamp<'a> {
    pid: &'a str,
    actor: &'a str,
    contribution: &'a str,
    graph_revision: i64,
    now: &'a str,
}

fn write_node(
    conn: &Connection,
    st: &Stamp<'_>,
    id: &str,
    revision: i64,
    n: &NodeWrite<'_>,
) -> GResult<()> {
    conn.execute(
        "INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,status,namespace,client_key,properties,derivation,lifecycle,reason,merged_into,created_by,contribution_id,graph_revision,created_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
        rusqlite::params![
            st.pid, id, revision, n.ty, n.title, n.body, Value::from(n.aliases.to_vec()).to_string(), n.status,
            n.namespace, n.client_key, Value::Object(n.properties.clone()).to_string(), n.derivation, n.lifecycle,
            n.reason, n.merged_into, st.actor, st.contribution, st.graph_revision, st.now
        ],
    )?;
    for (i, p) in n.provenance.iter().enumerate() {
        conn.execute(
            "INSERT INTO graph_node_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![st.pid, id, revision, i as i64, p.to_string()],
        )?;
    }
    Ok(())
}

fn write_edge(
    conn: &Connection,
    st: &Stamp<'_>,
    id: &str,
    revision: i64,
    e: &EdgeWrite<'_>,
) -> GResult<()> {
    conn.execute(
        "INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,reason,created_by,contribution_id,graph_revision,created_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        rusqlite::params![
            st.pid, id, revision, e.ty, e.from, e.to, Value::Object(e.properties.clone()).to_string(), e.derivation,
            e.lifecycle, e.reason, st.actor, st.contribution, st.graph_revision, st.now
        ],
    )?;
    for (i, p) in e.provenance.iter().enumerate() {
        conn.execute(
            "INSERT INTO graph_edge_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![st.pid, id, revision, i as i64, p.to_string()],
        )?;
    }
    Ok(())
}

/// The contribution status (receipt) of one contribution made by `actor_id`.
pub fn get_contribution_status(
    conn: &Connection,
    project_id: &str,
    contribution_id: &str,
    actor_id: &str,
) -> GResult<Value> {
    let r: Option<String> = conn
        .query_row(
            "SELECT receipt FROM graph_contributions WHERE project_id=?1 AND id=?2 AND actor_id=?3",
            (project_id.to_ascii_lowercase(), contribution_id, actor_id),
            |r| r.get(0),
        )
        .ok();
    let receipt = r.ok_or_else(|| GraphError::api(404, "NOT_FOUND", "Contribution not found."))?;
    Ok(stored(serde_json::from_str(&receipt).map_err(|e| {
        GraphError::api(500, "INVALID_STATE", e.to_string())
    })?))
}

/// Validates and (when conflict-free) applies a contribution. Returns the receipt object.
/// A schema failure and an id reused with different content are returned without being stored.
/// `Err(Db(CB451))` when the project is archived.
pub fn submit_contribution(
    db: &Db,
    now: Timestamp,
    ids: &dyn IdGen,
    who: &Contributor<'_>,
    raw: &Value,
) -> GResult<Value> {
    let request_digest = digest(raw);
    let Ok(input) = parse_contribution(raw) else {
        let id = raw
            .get("contributionId")
            .and_then(Value::as_str)
            .unwrap_or("invalid");
        let mut r = returned(
            id,
            vec![conflict(
                "INVALID_SCHEMA",
                "Contribution does not match the registry/schema or provenance requirements.",
                None,
            )],
            0,
        );
        r["graphRevision"] = 0.into();
        return Ok(r);
    };
    let conn = db.writer();
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match apply(&conn, now, ids, who, raw, &input, &request_digest) {
        Ok(r) => {
            conn.execute_batch("COMMIT")?;
            Ok(r)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn apply(
    conn: &Connection,
    now: Timestamp,
    ids: &dyn IdGen,
    who: &Contributor<'_>,
    raw: &Value,
    input: &Contribution,
    request_digest: &str,
) -> GResult<Value> {
    let pid = who.project_id.to_ascii_lowercase();
    let pid = pid.as_str();
    let old: Option<(String, String, String)> = conn
        .query_row(
            "SELECT actor_id, digest, receipt FROM graph_contributions WHERE project_id=?1 AND id=?2",
            (pid, &input.contribution_id),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let head: i64 = conn
        .query_row(
            "SELECT revision FROM graph_sequences WHERE project_id=?1",
            [pid],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if let Some((actor, dig, receipt)) = old {
        if actor == who.actor_id && dig == request_digest {
            return Ok(stored(serde_json::from_str(&receipt).map_err(|e| {
                GraphError::api(500, "INVALID_STATE", e.to_string())
            })?));
        }
        return Ok(returned(
            &input.contribution_id,
            vec![conflict(
                "IDEMPOTENCY_KEY_REUSED",
                "Contribution id is already used.",
                None,
            )],
            head,
        ));
    }

    let mut run = Run {
        conn,
        pid,
        scopes: who.scopes,
        conflicts: Vec::new(),
        refs: HashMap::new(),
        projected: HashMap::new(),
    };
    let count =
        input.nodes.len() + input.edges.len() + input.revisions.len() + input.edge_revisions.len();
    if count == 0 || count > MAX_ITEMS || raw.to_string().len() > MAX_BYTES {
        run.push(
            "SIZE_LIMIT",
            "Contribution must contain 1–200 items and fit the byte budget.",
            None,
        );
    }
    if input.base_revision.is_some_and(|b| b != head) {
        run.push("STALE_BASE", "Graph revision changed.", None);
    }
    let new_nodes: Vec<(&NodeInput, String)> = input
        .nodes
        .iter()
        .map(|n| (n, ids.new_id().to_string()))
        .collect();
    for (node, id) in &new_nodes {
        if let Some(r) = &node.r#ref {
            if run.refs.contains_key(r) {
                run.push(
                    "INVALID_REFERENCE",
                    "Duplicate temporary node reference.",
                    None,
                );
            }
            run.refs.insert(r.clone(), id.clone());
        }
    }
    for edge in &input.edges {
        for endpoint in [&edge.from, &edge.to] {
            if !run.refs.contains_key(endpoint) && !is_uuid_shape(endpoint) {
                run.push(
                    "INVALID_RELATION",
                    "Endpoint must be a UUID or a contribution reference.",
                    None,
                );
            }
        }
    }

    let endpoint_ids: Vec<String> = dedup(
        input
            .edges
            .iter()
            .flat_map(|e| [run.resolve(&e.from), run.resolve(&e.to)])
            .chain(input.revisions.iter().map(|r| r.node_id.clone()))
            .chain(input.revisions.iter().filter_map(|r| r.merged_into.clone()))
            .chain(
                input
                    .edge_revisions
                    .iter()
                    .flat_map(|e| [e.from.clone(), e.to.clone()].into_iter().flatten()),
            )
            .filter(|id| is_uuid_shape(id)),
    );
    for c in load_heads(conn, pid, &endpoint_ids)? {
        run.projected.insert(c.id.clone(), c);
    }
    for (node, id) in &new_nodes {
        run.projected.insert(
            id.clone(),
            Cur {
                id: id.clone(),
                revision: 1,
                ty: node.node_type.clone(),
                title: node.title.clone(),
                body: node.body.clone(),
                status: node.status.clone(),
                aliases: node.aliases.clone(),
                properties: node.properties.clone(),
                derivation: node.derivation.clone(),
                lifecycle: "active".into(),
                namespace: node.namespace.clone(),
                client_key: node.client_key.clone(),
                merged_into: None,
                reason: None,
            },
        );
    }

    // Revisions of existing nodes.
    let mut revisions: Vec<(Cur, &Revision)> = Vec::new();
    for (i, rev) in input.revisions.iter().enumerate() {
        let before = run.projected.get(&rev.node_id).cloned();
        let Some(before) = before.filter(|_| !revisions.iter().any(|(b, _)| b.id == rev.node_id))
        else {
            run.push(
                "INVALID_TARGET",
                "Revision target unavailable or repeated.",
                Some(i),
            );
            continue;
        };
        if rev
            .properties
            .as_ref()
            .is_some_and(|p| p.contains_key(dead_end::KEY))
            && !is_knowledge_type(&before.ty)
        {
            run.push(
                "INVALID_SCHEMA",
                "properties.deadEnd belongs on a knowledge node.",
                Some(i),
            );
        }
        if before.revision != rev.expected_revision {
            let mut c = conflict("STALE_REVISION", "Node revision changed.", Some(i));
            c["currentRevision"] = before.revision.into();
            run.conflicts.push(c);
        }
        if rev.lifecycle.as_deref() == Some("withdrawn")
            && rev.reason.as_deref().is_none_or(|r| r.trim().is_empty())
        {
            run.push("WITHDRAW_REASON", "Withdrawal requires a reason.", Some(i));
        }
        if rev.lifecycle.as_deref() == Some("merged_into")
            && rev
                .merged_into
                .as_ref()
                .is_none_or(|m| *m == rev.node_id || !run.projected.contains_key(m))
        {
            run.push(
                "INVALID_MERGE",
                "A merge requires a different existing target in the same project.",
                Some(i),
            );
        }
        let final_lifecycle = rev.lifecycle.as_deref().unwrap_or(&before.lifecycle);
        let final_redirect = rev.merged_into.as_ref().or(before.merged_into.as_ref());
        if (final_lifecycle == "merged_into") != final_redirect.is_some() {
            run.push(
                "INVALID_MERGE",
                "A redirect is valid only for a merged node.",
                Some(i),
            );
        }
        if before.lifecycle == "merged_into"
            && rev.lifecycle.as_deref().is_some_and(|l| l != "merged_into")
        {
            run.push(
                "INVALID_MERGE",
                "Merged nodes retain their redirect.",
                Some(i),
            );
        }
        let after = Cur {
            title: rev.title.clone().unwrap_or_else(|| before.title.clone()),
            body: rev.body.clone().unwrap_or_else(|| before.body.clone()),
            status: rev.status.clone().or_else(|| before.status.clone()),
            aliases: rev
                .aliases
                .clone()
                .unwrap_or_else(|| before.aliases.clone()),
            properties: rev
                .properties
                .clone()
                .unwrap_or_else(|| before.properties.clone()),
            derivation: rev
                .derivation
                .clone()
                .unwrap_or_else(|| before.derivation.clone()),
            lifecycle: rev
                .lifecycle
                .clone()
                .unwrap_or_else(|| before.lifecycle.clone()),
            revision: before.revision + 1,
            ..before.clone()
        };
        run.projected.insert(rev.node_id.clone(), after);
        revisions.push((before, rev));
    }
    for (i, (before, rev)) in revisions.iter().enumerate() {
        let final_lifecycle = rev
            .lifecycle
            .as_deref()
            .unwrap_or(&before.lifecycle)
            .to_owned();
        let final_redirect = rev
            .merged_into
            .clone()
            .or_else(|| before.merged_into.clone());
        if let (true, Some(redirect)) = (final_lifecycle == "merged_into", final_redirect) {
            let ok_target = run
                .projected
                .get(&redirect)
                .is_some_and(|t| t.ty == before.ty && t.lifecycle == "active");
            if !ok_target {
                run.push(
                    "INVALID_MERGE",
                    "A merge requires an active target of the same type.",
                    Some(i),
                );
            }
        }
    }

    // A merge moves relations as ordinary edge revisions, so every later step sees them.
    let explicit = input.edge_revisions.len();
    let moved = merge_redirects(&mut run, input, &revisions, who.can_publish)?;
    let mut full = input.clone();
    // For each added revision, in order: the index in `revisions` of the merge that moved it.
    let (merge_items, moved): (Vec<usize>, Vec<EdgeRevision>) = moved.into_iter().unzip();
    full.edge_revisions.extend(moved);

    // One probe for every node against existing heads.
    let mut probes: Vec<Probe> = new_nodes
        .iter()
        .enumerate()
        .map(|(i, (n, id))| Probe {
            key: format!("n{i}"),
            ty: n.node_type.clone(),
            title: n.title.clone(),
            aliases: n.aliases.clone(),
            id: id.clone(),
        })
        .collect();
    for (i, (_, rev)) in revisions.iter().enumerate() {
        if let Some(a) = run.projected.get(&rev.node_id) {
            probes.push(Probe {
                key: format!("r{i}"),
                ty: a.ty.clone(),
                title: a.title.clone(),
                aliases: a.aliases.clone(),
                id: a.id.clone(),
            });
        }
    }
    let duplicated = duplicate_probes(conn, pid, &probes)?;

    let new_names: Vec<Names> = new_nodes
        .iter()
        .map(|(n, _)| Names::new(&n.node_type, &n.title, &n.aliases))
        .collect();
    for (i, (node, id)) in new_nodes.iter().enumerate() {
        run.validate_node(
            &node.node_type,
            &node.body,
            &node.properties,
            node_record_bytes(node),
            i,
            duplicated.contains(&format!("n{i}")),
        );
        if let Some(key) = &node.client_key {
            let exists = conn
                .query_row(
                    "SELECT 1 FROM graph_identities WHERE project_id=?1 AND namespace=?2 AND client_key=?3",
                    (pid, &node.namespace, key),
                    |_| Ok(()),
                )
                .is_ok();
            if exists {
                run.push("DUPLICATE_ENTITY", "Client key already exists.", Some(i));
            }
        }
        for (j, (other, other_id)) in new_nodes[..i].iter().enumerate() {
            let same_key = node.client_key.is_some()
                && node.namespace == other.namespace
                && node.client_key == other.client_key;
            if other_id != id && (same_key || new_names[j].duplicates(&new_names[i])) {
                run.push(
                    "DUPLICATE_ENTITY",
                    "Contribution contains duplicate entities.",
                    Some(i),
                );
            }
        }
    }
    for (i, (_, rev)) in revisions.iter().enumerate() {
        if let Some(after) = run.projected.get(&rev.node_id).cloned() {
            let bytes = cur_record_bytes(&after, &rev.provenance);
            run.validate_node(
                &after.ty,
                &after.body,
                &after.properties,
                bytes,
                i,
                duplicated.contains(&format!("r{i}")),
            );
        }
    }
    let changed: Vec<Cur> = new_nodes
        .iter()
        .map(|(_, id)| id.clone())
        .chain(revisions.iter().map(|(_, r)| r.node_id.clone()))
        .filter_map(|id| run.projected.get(&id).cloned())
        .collect();
    let changed_names: Vec<Names> = changed
        .iter()
        .map(|n| Names::new(&n.ty, &n.title, &n.aliases))
        .collect();
    for (i, node) in changed_names.iter().enumerate() {
        for other in &changed_names[..i] {
            if other.duplicates(node) {
                run.push(
                    "DUPLICATE_ENTITY",
                    "Final contribution state contains duplicate identities.",
                    Some(i),
                );
            }
        }
    }

    for (i, edge) in input.edges.iter().enumerate() {
        let size = json!({"type": edge.edge_type, "from": edge.from, "to": edge.to, "provenance": edge.provenance,
                          "derivation": edge.derivation, "properties": edge.properties}).to_string().len();
        if size > 32000 {
            run.push(
                "SIZE_LIMIT",
                "Edge exceeds the complete record budget.",
                Some(i),
            );
        }
        run.validate_edge(
            &edge.edge_type,
            &edge.from,
            &edge.to,
            &edge.properties,
            &edge.from,
            &edge.to,
            i,
        );
    }
    let mut old_edges: HashMap<String, CurEdge> = HashMap::new();
    if !full.edge_revisions.is_empty() {
        let eids: Vec<String> = full
            .edge_revisions
            .iter()
            .map(|e| e.edge_id.clone())
            .collect();
        let found = load_edge_heads(conn, pid, &eids, false, false)?;
        let more_ids: Vec<String> = found
            .iter()
            .flat_map(|e| [e.from_id.clone(), e.to_id.clone()])
            .collect();
        for e in found {
            old_edges.insert(e.id.clone(), e);
        }
        for n in load_heads(conn, pid, &more_ids)? {
            run.projected.entry(n.id.clone()).or_insert(n);
        }
    }
    let mut seen_edges: HashSet<&str> = HashSet::new();
    for (i, rev) in full.edge_revisions.iter().enumerate() {
        let Some(old_edge) = old_edges
            .get(&rev.edge_id)
            .filter(|_| !seen_edges.contains(rev.edge_id.as_str()))
        else {
            run.push(
                "INVALID_TARGET",
                "Edge target unavailable or repeated.",
                Some(i),
            );
            continue;
        };
        seen_edges.insert(&rev.edge_id);
        let checked = run.conflicts.len();
        if old_edge.revision != rev.expected_revision {
            run.push("STALE_REVISION", "Edge revision changed.", Some(i));
        }
        if rev.lifecycle.as_deref() == Some("withdrawn")
            && rev.reason.as_deref().is_none_or(|r| r.trim().is_empty())
        {
            run.push("WITHDRAW_REASON", "Withdrawal requires a reason.", Some(i));
        }
        let (ty, from, to) = (
            rev.edge_type.clone().unwrap_or_else(|| old_edge.ty.clone()),
            rev.from.clone().unwrap_or_else(|| old_edge.from_id.clone()),
            rev.to.clone().unwrap_or_else(|| old_edge.to_id.clone()),
        );
        let props = rev
            .properties
            .clone()
            .unwrap_or_else(|| old_edge.properties.clone());
        if i < explicit || rev.lifecycle.as_deref() != Some("withdrawn") {
            run.validate_edge(&ty, &from, &to, &props, &from, &to, i);
        } else {
            // What the server withdraws may break a rule of its type, but must be in scope.
            let ty = |id: &str| run.projected.get(id).map(|n| n.ty.clone());
            let (f, t) = (ty(&from).unwrap_or_default(), ty(&to).unwrap_or_default());
            run.validate_edge_scope(&f, &t, i);
        }
        // The author never wrote a revision the server added: point at the merge instead.
        if i >= explicit {
            let item = merge_items[i - explicit];
            let (gone, merge) = &revisions[item];
            let keep = merge.merged_into.as_deref().unwrap_or_default();
            for c in &mut run.conflicts[checked..] {
                c["message"] = format!(
                    "{} (relation {} of type {}, moved by the merge of {} into {keep})",
                    c["message"].as_str().unwrap_or_default(),
                    old_edge.id,
                    old_edge.ty,
                    gone.id
                )
                .into();
                c["item"] = item.into();
            }
        }
    }

    // New status notes explicitly retire their predecessor.
    for (node, id) in new_nodes
        .iter()
        .filter(|(n, _)| ["status_update", "handoff_note"].contains(&n.node_type.as_str()))
    {
        let current = query_all(
            conn,
            "SELECT n.id FROM graph_node_heads h JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
             WHERE h.project_id=:pid AND n.type=:ty AND n.lifecycle='active'",
            &vec![(":pid", text(pid)), (":ty", text(&node.node_type))],
            |r| Ok(r.get::<_, String>(0)?),
        )?;
        for previous in current {
            let edge = input.edges.iter().any(|e| {
                e.edge_type == "supersedes"
                    && run.resolve(&e.from) == *id
                    && run.resolve(&e.to) == previous
            });
            let rev = input
                .revisions
                .iter()
                .any(|r| r.node_id == previous && r.lifecycle.as_deref() == Some("superseded"));
            if !edge || !rev {
                run.push(
                    "SUPERSESSION_REQUIRED",
                    "A new status/handoff note must explicitly supersede active predecessors.",
                    None,
                );
            }
        }
    }

    let page_warnings = document_rules(&mut run, &full, &new_nodes)?;
    let publish = publish_rules(&run, who, input, &new_nodes);
    let mut warnings = authoring_warnings(&run, &full, explicit, &new_nodes, &old_edges)?;
    warnings.extend(page_warnings);
    warnings.extend(publish.1);

    let applied = run.conflicts.is_empty();
    let next = head + 1;
    let mut node_ids: Vec<String> = Vec::new();
    let mut edge_ids: Vec<String> = Vec::new();
    let ts = now.to_string();
    if applied {
        let st = Stamp {
            pid,
            actor: who.actor_id,
            contribution: &input.contribution_id,
            graph_revision: next,
            now: &ts,
        };
        for (node, id) in &new_nodes {
            conn.execute(
                "INSERT INTO graph_node_heads(project_id,id,revision) VALUES(?1,?2,1)",
                (pid, id),
            )?;
            write_node(
                conn,
                &st,
                id,
                1,
                &NodeWrite {
                    ty: &node.node_type,
                    title: &node.title,
                    body: &node.body,
                    aliases: &node.aliases,
                    status: node.status.as_deref(),
                    namespace: &node.namespace,
                    client_key: node.client_key.as_deref(),
                    properties: &node.properties,
                    derivation: &node.derivation,
                    provenance: &node.provenance,
                    lifecycle: "active",
                    reason: None,
                    merged_into: None,
                },
            )?;
            if let Some(k) = &node.client_key {
                conn.execute(
                    "INSERT INTO graph_identities(project_id,id,namespace,client_key) VALUES(?1,?2,?3,?4)",
                    (pid, id, &node.namespace, k),
                )?;
            }
            node_ids.push(id.clone());
        }
        for (before, rev) in &revisions {
            conn.execute(
                "UPDATE graph_node_heads SET revision=revision+1 WHERE project_id=?1 AND id=?2 AND revision=?3",
                (pid, &before.id, before.revision),
            )?;
            let lifecycle = rev.lifecycle.as_deref().unwrap_or(&before.lifecycle);
            write_node(
                conn,
                &st,
                &before.id,
                before.revision + 1,
                &NodeWrite {
                    ty: &before.ty,
                    title: rev.title.as_deref().unwrap_or(&before.title),
                    body: rev.body.as_deref().unwrap_or(&before.body),
                    aliases: rev.aliases.as_deref().unwrap_or(&before.aliases),
                    status: rev.status.as_deref().or(before.status.as_deref()),
                    namespace: &before.namespace,
                    client_key: before.client_key.as_deref(),
                    properties: rev.properties.as_ref().unwrap_or(&before.properties),
                    derivation: rev.derivation.as_deref().unwrap_or(&before.derivation),
                    provenance: &rev.provenance,
                    lifecycle,
                    reason: rev.reason.as_deref().or(before.reason.as_deref()),
                    merged_into: rev.merged_into.as_deref().or(before.merged_into.as_deref()),
                },
            )?;
            node_ids.push(before.id.clone());
        }
        for (id, value) in &publish.0 {
            if *value {
                conn.execute(
                    "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,set_at,graph_revision) VALUES(?1,?2,'agent',?3,?4,?5) ON CONFLICT DO NOTHING",
                    (pid, id, who.actor_id, &ts, next),
                )?;
            } else {
                conn.execute(
                    "DELETE FROM graph_node_public WHERE project_id=?1 AND node_id=?2",
                    (pid, id),
                )?;
            }
        }
        for edge in &input.edges {
            let id = ids.new_id().to_string();
            conn.execute(
                "INSERT INTO graph_edge_heads(project_id,id,revision) VALUES(?1,?2,1)",
                (pid, &id),
            )?;
            write_edge(
                conn,
                &st,
                &id,
                1,
                &EdgeWrite {
                    ty: &edge.edge_type,
                    from: &run.resolve(&edge.from),
                    to: &run.resolve(&edge.to),
                    properties: &edge.properties,
                    derivation: &edge.derivation,
                    provenance: &edge.provenance,
                    lifecycle: "active",
                    reason: None,
                },
            )?;
            edge_ids.push(id);
        }
        for rev in &full.edge_revisions {
            let prev = old_edges
                .get(&rev.edge_id)
                .ok_or_else(|| GraphError::api(500, "INVALID_STATE", "Missing validated edge."))?;
            conn.execute(
                "UPDATE graph_edge_heads SET revision=revision+1 WHERE project_id=?1 AND id=?2 AND revision=?3",
                (pid, &prev.id, prev.revision),
            )?;
            let reason = rev
                .reason
                .as_deref()
                .or(prev.reason.as_deref())
                .filter(|r| !r.is_empty());
            write_edge(
                conn,
                &st,
                &prev.id,
                prev.revision + 1,
                &EdgeWrite {
                    ty: rev.edge_type.as_deref().unwrap_or(&prev.ty),
                    from: rev.from.as_deref().unwrap_or(&prev.from_id),
                    to: rev.to.as_deref().unwrap_or(&prev.to_id),
                    properties: rev.properties.as_ref().unwrap_or(&prev.properties),
                    derivation: rev.derivation.as_deref().unwrap_or(&prev.derivation),
                    provenance: &rev.provenance,
                    lifecycle: rev.lifecycle.as_deref().unwrap_or(&prev.lifecycle),
                    reason,
                },
            )?;
            edge_ids.push(prev.id.clone());
        }
        conn.execute(
            "INSERT INTO graph_sequences(project_id,revision) VALUES(?1,?2) ON CONFLICT(project_id) DO UPDATE SET revision=excluded.revision",
            (pid, next),
        )?;
    }
    let receipt = json!({
        "contributionId": input.contribution_id,
        "status": if applied { "applied" } else { "returned" },
        "conflicts": run.conflicts,
        "warnings": warnings,
        "nodeIds": node_ids,
        "edgeIds": edge_ids,
        "graphRevision": if applied { next } else { head },
    });
    conn.execute(
        "INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        rusqlite::params![pid, input.contribution_id, who.actor_id, request_digest, receipt.to_string(), receipt["graphRevision"].as_i64(), ts],
    )?;
    Ok(receipt)
}

/// The edge revisions that move every active relation of a merged node to the surviving one,
/// except those the contribution revises itself, which must already do the same.
///
/// INV: a moved or withdrawn relation keeps its own provenance. A merge in which the server would
/// move a relation so that a reader without project context newly sees it is refused; merging may
/// still hide one, and what the author revises in `edge_revisions` is their choice. A contribution
/// that leaves an active relation on a node it merges is refused.
fn merge_redirects(
    run: &mut Run<'_>,
    input: &Contribution,
    revisions: &[(Cur, &Revision)],
    can_publish: bool,
) -> GResult<Vec<(usize, EdgeRevision)>> {
    let mut merges: HashMap<&str, (usize, &str, &Revision)> = HashMap::new();
    for (i, (before, rev)) in revisions.iter().enumerate() {
        if before.lifecycle == "merged_into" || rev.lifecycle.as_deref() != Some("merged_into") {
            continue;
        }
        let Some(target) = rev.merged_into.as_deref() else {
            continue;
        };
        if run
            .projected
            .get(target)
            .is_some_and(|t| t.ty == before.ty && t.lifecycle == "active")
        {
            merges.insert(&before.id, (i, target, rev));
        }
    }
    if merges.is_empty() {
        return Ok(Vec::new());
    }
    let ids = dedup(
        merges
            .iter()
            .flat_map(|(from, (_, to, _))| [(*from).to_owned(), (*to).to_owned()]),
    );
    let mut stored = load_edge_heads(run.conn, run.pid, &ids, true, true)?;
    let hidden = repo_edges(run.conn, run.pid, &stored)?;
    let ends = dedup(
        stored
            .iter()
            .flat_map(|e| [e.from_id.clone(), e.to_id.clone()])
            .chain(ids.iter().cloned()),
    );
    let visible = visible_ids(run.conn, run.pid, &ends)?;
    let seen = |e: &CurEdge| {
        !hidden.contains(&e.id) && visible.contains(&e.from_id) && visible.contains(&e.to_id)
    };
    // Visible relations first, then those without a hiding source, so that of two repeats the
    // one more readers see stays.
    stored.sort_by_cached_key(|e| (!seen(e), hidden.contains(&e.id), e.id.clone()));
    // Whether readers may see a node once this contribution is applied. A mark is enough, also one
    // that is only requested, or on a page that a citation hides: this contribution can change that.
    let marked = marked_ids(run.conn, run.pid, &ends)?;
    let will_see = |id: &str| {
        let revision = input.revisions.iter().find(|r| r.node_id == id);
        if revision.is_some_and(|r| cites_repo(&r.provenance)) {
            return false;
        }
        match revision.and_then(|r| r.public) {
            Some(true) => true,
            Some(false) if can_publish => false,
            _ => marked.contains(id),
        }
    };
    let end = |id: &str| merges.get(id).map_or(id, |m| m.1).to_owned();
    let revised: HashMap<&str, &EdgeRevision> = input
        .edge_revisions
        .iter()
        .map(|r| (r.edge_id.as_str(), r))
        .collect();
    let (incident, others): (Vec<CurEdge>, Vec<CurEdge>) = stored.into_iter().partition(|e| {
        merges.contains_key(e.from_id.as_str()) || merges.contains_key(e.to_id.as_str())
    });

    let revised_ids: Vec<String> = revised.keys().map(|id| (*id).to_owned()).collect();
    // Each relation this contribution revises and leaves active: its id and how it ends up.
    let mut authored: Vec<(String, (String, String, String), bool)> = Vec::new();
    for e in load_edge_heads(run.conn, run.pid, &revised_ids, false, false)? {
        let r = revised[e.id.as_str()];
        if r.lifecycle.as_deref().unwrap_or(&e.lifecycle) == "active" {
            let relation = (
                r.edge_type.clone().unwrap_or(e.ty),
                r.from.clone().unwrap_or(e.from_id),
                r.to.clone().unwrap_or(e.to_id),
            );
            authored.push((e.id, relation, cites_repo(&r.provenance)));
        }
    }

    // The relations that are active next to the moved ones, and whether every copy is hidden from
    // readers without project context.
    let mut taken: HashMap<(String, String, String), bool> = HashMap::new();
    let take = |taken: &mut HashMap<_, bool>, relation, hidden: bool| {
        *taken.entry(relation).or_insert(true) &= hidden;
    };
    for e in &input.edges {
        let relation = (
            e.edge_type.clone(),
            run.resolve(&e.from),
            run.resolve(&e.to),
        );
        take(&mut taken, relation, cites_repo(&e.provenance));
    }
    let moving: HashSet<&str> = incident.iter().map(|e| e.id.as_str()).collect();
    for (id, relation, hidden) in authored {
        // The loop over `incident` judges the revisions of relations that had to move.
        let left =
            merges.contains_key(relation.1.as_str()) || merges.contains_key(relation.2.as_str());
        if !left || !moving.contains(id.as_str()) {
            take(&mut taken, relation, hidden);
        }
    }
    let left = taken.keys().find_map(|(_, from, to)| {
        let merge = merges
            .get(from.as_str())
            .or_else(|| merges.get(to.as_str()));
        merge.map(|m| m.0)
    });
    if let Some(item) = left {
        run.push(
            "INVALID_MERGE",
            "A relationship of this contribution ends at a node it merges. Link the surviving node instead.",
            Some(item),
        );
    }
    for e in others {
        if !revised.contains_key(e.id.as_str()) {
            let is_hidden = hidden.contains(&e.id);
            take(&mut taken, (e.ty, e.from_id, e.to_id), is_hidden);
        }
    }

    let mut out = Vec::new();
    for edge in &incident {
        let Some(&(item, _, merge)) = merges
            .get(edge.from_id.as_str())
            .or_else(|| merges.get(edge.to_id.as_str()))
        else {
            continue;
        };
        let (from, to) = (end(&edge.from_id), end(&edge.to_id));
        if edge.ty == "contradicts" && from == to {
            run.push(
                "INVALID_MERGE",
                "Contradictory claims must remain separate.",
                Some(item),
            );
            continue;
        }
        let drop = if from == to {
            Some("it would join a node to itself")
        } else {
            None
        };
        let relation = (edge.ty.clone(), from.clone(), to.clone());
        // A hidden copy does not replace a public relation.
        let is_hidden = hidden.contains(&edge.id);
        let repeats = taken.get(&relation).is_some_and(|h| is_hidden || !h);
        let exposes =
            drop.is_none() && !is_hidden && !seen(edge) && will_see(&from) && will_see(&to);
        let refusal = exposes.then(|| {
            format!(
                "Merging would show relation {} ({} from {} to {}) to readers who cannot see it now. Move or withdraw it with edgeRevisions.",
                edge.id, edge.ty, edge.from_id, edge.to_id
            )
        });
        if let Some(r) = revised.get(edge.id.as_str()) {
            let lifecycle = r.lifecycle.as_deref().unwrap_or(&edge.lifecycle);
            // Withdrawing is right only for a relation that cannot move.
            let ok = if lifecycle == "withdrawn" {
                drop.is_some() || repeats || exposes
            } else {
                lifecycle == "active"
                    && r.edge_type.as_deref().unwrap_or(&edge.ty) == edge.ty
                    && r.from.as_deref().unwrap_or(&edge.from_id) == from
                    && r.to.as_deref().unwrap_or(&edge.to_id) == to
            };
            if !ok || r.expected_revision != edge.revision {
                run.push(
                    "INVALID_MERGE",
                    "Edge revisions of a merged node must preserve and redirect its relationships.",
                    Some(item),
                );
            }
            continue;
        }
        let drop =
            drop.or_else(|| repeats.then_some("the surviving node already has this relation"));
        if drop.is_none() {
            take(&mut taken, relation, is_hidden);
            if let Some(message) = refusal {
                run.push("INVALID_MERGE", &message, Some(item));
            }
        }
        let reason = merge.reason.clone();
        let moved = EdgeRevision {
            edge_id: edge.id.clone(),
            expected_revision: edge.revision,
            edge_type: None,
            from: drop.is_none().then_some(from),
            to: drop.is_none().then_some(to),
            provenance: edge_provenance(run.conn, run.pid, edge)?,
            properties: None,
            derivation: None,
            lifecycle: drop.map(|_| "withdrawn".to_owned()),
            reason: match drop {
                Some(why) => Some(format!(
                    "Withdrawn by a merge: {why}. {}",
                    reason.unwrap_or_default()
                )),
                None => reason,
            },
        };
        out.push((item, moved));
    }
    Ok(out)
}

/// Which of the nodes `ids` a reader without project context sees, inactive ones included.
fn visible_ids(conn: &Connection, pid: &str, ids: &[String]) -> GResult<HashSet<String>> {
    let found = query_all(
        conn,
        &format!(
            "SELECT x.value FROM json_each(:ids) x WHERE {}",
            visibility::node_visible("x.value", true, "1")
        ),
        &vec![
            (":pid", text(pid)),
            (":ids", list(Some(ids))),
            (":ctx", 0i64.into()),
            (":inc", 1i64.into()),
        ],
        |r| Ok(r.get::<_, String>(0)?),
    )?;
    Ok(found.into_iter().collect())
}

/// Which of the nodes `ids` are marked public, whether or not something else hides them.
fn marked_ids(conn: &Connection, pid: &str, ids: &[String]) -> GResult<HashSet<String>> {
    let found = query_all(
        conn,
        "SELECT node_id FROM graph_node_public WHERE project_id=:pid AND node_id IN (SELECT value FROM json_each(:ids))",
        &vec![(":pid", text(pid)), (":ids", list(Some(ids)))],
        |r| Ok(r.get::<_, String>(0)?),
    )?;
    Ok(found.into_iter().collect())
}

/// Whether these sources hide a relation from readers without project context.
fn cites_repo(provenance: &[Value]) -> bool {
    provenance.iter().any(|p| p["kind"] == "repo")
}

/// The ids of the `edges` whose sources hide them, as `cites_repo` says.
fn repo_edges(conn: &Connection, pid: &str, edges: &[CurEdge]) -> GResult<HashSet<String>> {
    let ids: Vec<String> = edges.iter().map(|e| e.id.clone()).collect();
    let found = query_all(
        conn,
        "SELECT h.id FROM json_each(:ids) x CROSS JOIN graph_edge_heads h ON h.project_id=:pid AND h.id=x.value
         WHERE EXISTS (SELECT 1 FROM graph_edge_provenance p WHERE p.project_id=h.project_id AND p.id=h.id
           AND p.revision=h.revision AND json_extract(p.locator,'$.kind')='repo')",
        &vec![(":pid", text(pid)), (":ids", list(Some(&ids)))],
        |r| Ok(r.get::<_, String>(0)?),
    )?;
    Ok(found.into_iter().collect())
}

fn edge_provenance(conn: &Connection, pid: &str, edge: &CurEdge) -> GResult<Vec<Value>> {
    let locators = query_all(
        conn,
        "SELECT locator FROM graph_edge_provenance WHERE project_id=:pid AND id=:id AND revision=:rev ORDER BY ordinal",
        &vec![
            (":pid", text(pid)),
            (":id", text(&edge.id)),
            (":rev", edge.revision.into()),
        ],
        |r| Ok(r.get::<_, String>(0)?),
    )?;
    let invalid = |_| GraphError::api(500, "INVALID_STATE", "Stored provenance is not valid JSON.");
    locators
        .iter()
        .map(|l| serde_json::from_str(l).map_err(invalid))
        .collect()
}

/// The title trigram sets of one type's existing heads, back to back in one list.
struct Titles {
    trigrams: Vec<Trigram>,
    /// Where each head's set ends in `trigrams`.
    ends: Vec<usize>,
    /// By trigram: how many heads have it.
    count: Vec<u32>,
    /// By trigram: the last head that has it, counted from 1.
    last: Vec<usize>,
}

impl Titles {
    fn new() -> Self {
        Self {
            trigrams: Vec::new(),
            ends: Vec::new(),
            count: vec![0; TRIGRAMS],
            last: vec![0; TRIGRAMS],
        }
    }

    fn push(&mut self, title: &str) {
        let head = self.ends.len() + 1;
        each_trigram(title, |t| {
            let at = usize::from(t);
            if self.last[at] != head {
                self.last[at] = head;
                self.count[at] += 1;
                self.trigrams.push(t);
            }
        });
        self.ends.push(self.trigrams.len());
    }

    fn get(&self, head: usize) -> &[Trigram] {
        let start = head.checked_sub(1).map_or(0, |h| self.ends[h]);
        &self.trigrams[start..self.ends[head]]
    }

    fn iter(&self) -> impl Iterator<Item = &[Trigram]> {
        let mut start = 0;
        self.ends.iter().map(move |end| {
            let set = &self.trigrams[start..*end];
            start = *end;
            set
        })
    }

    /// Trigrams of `probe` of which every similar title has at least one: such a title shares at
    /// least ⌈0.88·b⌉ of the probe's b trigrams, so it misses at most b − ⌈0.88·b⌉ of them, and has
    /// one among any one more than that. The rarest ones give the fewest candidates.
    fn rarest(&self, probe: &Names) -> Vec<Trigram> {
        let mut rarest = probe.trigrams.clone();
        // Ties by trigram: `near_duplicates_counted` needs one order for every title.
        rarest.sort_unstable_by_key(|t| (self.count[usize::from(*t)], *t));
        rarest.truncate(rarest.len() - (88 * rarest.len()).div_ceil(100) + 1);
        rarest
    }
}

/// The probe keys that have a probable duplicate among existing heads of the same type: another head
/// (any lifecycle) whose normalized title or alias equals one of the probe's normalized names, or
/// whose normalized title is at least `PROBABLE_DUPLICATE` similar to the probe's. Same result as
/// one SQL scan per probe (kept as `duplicate_probes_sql` for the equivalence tests), but the heads of
/// a type are read once and looked up in an index of the probes, not each probe in all heads.
fn duplicate_probes(conn: &Connection, pid: &str, probes: &[Probe]) -> GResult<HashSet<String>> {
    Ok(duplicate_probes_counted(conn, pid, probes)?.0)
}

/// `duplicate_probes` and the number of title comparisons it made.
fn duplicate_probes_counted(
    conn: &Connection,
    pid: &str,
    probes: &[Probe],
) -> GResult<(HashSet<String>, usize)> {
    let mut duplicated = HashSet::new();
    let mut compared = 0usize;
    let mut types: Vec<&str> = probes.iter().map(|p| p.ty.as_str()).collect();
    types.sort_unstable();
    types.dedup();
    for ty in types {
        let probes: Vec<(&Probe, Names)> = probes
            .iter()
            .filter(|p| p.ty == ty)
            .map(|p| (p, Names::new(&p.ty, &p.title, &p.aliases)))
            .collect();
        let mut by_id: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, (p, names)) in probes.iter().enumerate() {
            by_id.entry(&p.id).or_default().push(i);
            for name in &names.names {
                by_name.entry(name).or_default().push(i);
            }
        }
        // Per probe: whether it has a duplicate, and which head is the probe's own node.
        let mut hit = vec![false; probes.len()];
        let mut own = vec![None; probes.len()];
        let mut titles = Titles::new();
        let mut name = String::new();
        query_all(
            conn,
            "SELECT n.id, n.title, n.aliases FROM graph_node_heads h JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
             WHERE n.project_id=:pid AND n.type=:ty",
            &vec![(":pid", text(pid)), (":ty", text(ty))],
            |r| {
                let column = |i| -> rusqlite::Result<&str> { Ok(r.get_ref(i)?.as_str()?) };
                let (id, title, aliases) = (column(0)?, column(1)?, column(2)?);
                for i in by_id.get(id).into_iter().flatten() {
                    own[*i] = Some(titles.ends.len());
                }
                let mut named = |name: &str| {
                    for i in by_name.get(name).into_iter().flatten() {
                        hit[*i] |= probes[*i].0.id != id;
                    }
                };
                if aliases != "[]" {
                    let aliases: Vec<Value> = serde_json::from_str(aliases).unwrap_or_default();
                    for alias in aliases.iter().filter_map(Value::as_str) {
                        norm_title_into(alias, &mut name);
                        named(&name);
                    }
                }
                norm_title_into(title, &mut name);
                named(&name);
                titles.push(&name);
                Ok(())
            },
        )?;

        // Trigram → probes that a head with it may be similar to.
        let mut wanted: Vec<Vec<usize>> = vec![Vec::new(); TRIGRAMS];
        for (i, (_, names)) in probes.iter().enumerate().filter(|(i, _)| !hit[*i]) {
            for t in titles.rarest(names) {
                wanted[usize::from(t)].push(i);
            }
        }
        // Per probe: the last head compared with it.
        let mut checked = vec![None; probes.len()];
        for (head, title) in titles.iter().enumerate() {
            for t in title {
                for &i in &wanted[usize::from(*t)] {
                    if !hit[i] && own[i] != Some(head) && checked[i] != Some(head) {
                        checked[i] = Some(head);
                        compared += 1;
                        hit[i] = probes[i].1.similar(title);
                    }
                }
            }
        }
        for ((p, _), hit) in probes.iter().zip(hit) {
            if hit {
                duplicated.insert(p.key.clone());
            }
        }
    }
    Ok((duplicated, compared))
}

/// The nodes `(type, title, aliases)` that the Reviewer's rule calls a probable duplicate of an
/// earlier one, each once as `(earlier, later)` with one match that `allowed` accepts (not always the
/// oldest), and the number of title comparisons made. One match per node: many copies of a title
/// would otherwise make quadratically many pairs.
pub(crate) fn near_duplicates_counted(
    nodes: &[(&str, &str, &[String])],
    allowed: impl Fn(usize, usize) -> bool,
) -> (Vec<(usize, usize)>, usize) {
    let mut found = Vec::new();
    let mut compared = 0usize;
    let mut by_type: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, (ty, ..)) in nodes.iter().enumerate() {
        by_type.entry(ty).or_default().push(i);
    }
    for (ty, members) in by_type {
        let mut titles = Titles::new();
        for &i in &members {
            titles.push(&norm_title(nodes[i].1));
        }
        // Positions in `members` of the earlier nodes, by name and by rare title trigram. Two similar
        // titles share one of each other's rarest trigrams, as all are ranked in one order.
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_trigram: Vec<Vec<usize>> = vec![Vec::new(); TRIGRAMS];
        // Per earlier node: the last node compared with it.
        let mut checked = vec![None; members.len()];
        for (at, &i) in members.iter().enumerate() {
            let probe = Names::new(ty, nodes[i].1, nodes[i].2);
            let rarest = titles.rarest(&probe);
            let named = probe
                .names
                .iter()
                .flat_map(|n| by_name.get(n).into_iter().flatten())
                .copied()
                .find(|&e| allowed(members[e], i));
            let first = named.or_else(|| {
                rarest
                    .iter()
                    .flat_map(|t| &by_trigram[usize::from(*t)])
                    .copied()
                    .find(|&e| {
                        if checked[e] == Some(at) {
                            return false;
                        }
                        checked[e] = Some(at);
                        compared += 1;
                        probe.similar(titles.get(e)) && allowed(members[e], i)
                    })
            });
            if let Some(e) = first {
                found.push((members[e], i));
            }
            for t in rarest {
                by_trigram[usize::from(t)].push(at);
            }
            for name in probe.names {
                by_name.entry(name).or_default().push(at);
            }
        }
    }
    found.sort_unstable_by_key(|&(a, b)| (b, a));
    (found, compared)
}

/// The former probe: one SQL scan of every same-type head per probe, through the registered
/// `norm_title` and `similarity` functions. The reference `duplicate_probes` must equal.
#[cfg(test)]
fn duplicate_probes_sql(
    conn: &Connection,
    pid: &str,
    probes: &[Probe],
) -> GResult<HashSet<String>> {
    let mut duplicated: HashSet<String> = HashSet::new();
    for p in probes {
        let names: Vec<String> = std::iter::once(&p.title)
            .chain(p.aliases.iter())
            .map(|s| norm_title(s))
            .collect();
        let hit = query_all(
            conn,
            "SELECT 1 FROM graph_node_heads h JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
             WHERE n.project_id=:pid AND n.id<>:id AND n.type=:ty AND (
               norm_title(n.title) IN (SELECT value FROM json_each(:names))
               OR EXISTS (SELECT 1 FROM json_each(n.aliases) a WHERE norm_title(a.value) IN (SELECT value FROM json_each(:names)))
               OR similarity(norm_title(n.title), :norm)>=:thr) LIMIT 1",
            &vec![
                (":pid", text(pid)),
                (":id", text(&p.id)),
                (":ty", text(&p.ty)),
                (":names", list(Some(&names))),
                (":norm", text(&norm_title(&p.title))),
                (":thr", Sql::Real(PROBABLE_DUPLICATE)),
            ],
            |_| Ok(()),
        )?;
        if !hit.is_empty() {
            duplicated.insert(p.key.clone());
        }
    }
    Ok(duplicated)
}

/// Publish gate: the optional `public` flag on new nodes and revisions. Returns the mark ops to
/// apply and the PUBLIC_NOT_ALLOWED warnings for flags that were ignored.
fn publish_rules(
    run: &Run<'_>,
    who: &Contributor<'_>,
    input: &Contribution,
    new_nodes: &[(&NodeInput, String)],
) -> (Vec<(String, bool)>, Vec<Value>) {
    struct Ask {
        field: &'static str,
        item: usize,
        id: String,
        value: bool,
        hand_written: bool,
    }
    let hand = |ty: &str, prov: &[Value]| {
        layer(ty) != "project_context" && !prov.iter().any(|p| p["kind"] == "repo")
    };
    let mut asked: Vec<Ask> = Vec::new();
    let (mut ops, mut warnings): (Vec<(String, bool)>, Vec<Value>) = (Vec::new(), Vec::new());
    for (item, (node, id)) in new_nodes.iter().enumerate() {
        if let Some(v) = node.public {
            asked.push(Ask {
                field: "nodes",
                item,
                id: id.clone(),
                value: v,
                hand_written: hand(&node.node_type, &node.provenance),
            });
        }
    }
    let not_publishable = "Repository-derived and project_context nodes cannot be marked public; the flag was ignored.";
    for (item, r) in input.revisions.iter().enumerate() {
        match run.projected.get(&r.node_id).map(|c| c.ty.as_str()) {
            None => {
                if r.public.is_some() {
                    warnings.push(warning(
                        "PUBLIC_NOT_ALLOWED",
                        "The revision target is unknown; the public flag was ignored.".into(),
                        "revisions",
                        item,
                    ));
                }
            }
            Some(ty) if !hand(ty, &r.provenance) => {
                // A revision that makes a node repo-derived removes its mark.
                ops.push((r.node_id.clone(), false));
                if r.public == Some(true) {
                    warnings.push(warning(
                        "PUBLIC_NOT_ALLOWED",
                        not_publishable.into(),
                        "revisions",
                        item,
                    ));
                }
            }
            Some(_) => {
                if let Some(v) = r.public {
                    asked.push(Ask {
                        field: "revisions",
                        item,
                        id: r.node_id.clone(),
                        value: v,
                        hand_written: true,
                    });
                }
            }
        }
    }
    for a in asked {
        if who.can_publish && (a.hand_written || !a.value) {
            ops.push((a.id, a.value));
        } else {
            let msg = if who.can_publish {
                not_publishable
            } else {
                "Marking nodes public needs an editor-or-higher membership and the graph:contribute scope; the flag was ignored."
            };
            warnings.push(warning("PUBLIC_NOT_ALLOWED", msg.into(), a.field, a.item));
        }
    }
    (ops, warnings)
}

/// Reviewer rules for document_page nodes (ADR 0002): conflicts are appended to `run`, warnings returned.
#[allow(clippy::too_many_lines)]
fn document_rules(
    run: &mut Run<'_>,
    input: &Contribution,
    new_nodes: &[(&NodeInput, String)],
) -> GResult<Vec<Value>> {
    let mut warnings = Vec::new();
    let mut checked: Vec<(String, &'static str, usize)> = Vec::new();
    for (i, (node, id)) in new_nodes.iter().enumerate() {
        if node.node_type == "document_page" {
            checked.push((id.clone(), "nodes", i));
        }
    }
    for (i, r) in input.revisions.iter().enumerate() {
        if run
            .projected
            .get(&r.node_id)
            .is_some_and(|c| c.ty == "document_page")
            && (r.body.is_some() || r.properties.is_some())
        {
            checked.push((r.node_id.clone(), "revisions", i));
        }
    }
    let pages: Vec<(String, &'static str, usize, Cur)> = checked
        .into_iter()
        .filter_map(|(id, f, i)| {
            run.projected
                .get(&id)
                .filter(|p| p.lifecycle == "active")
                .map(|p| (id.clone(), f, i, p.clone()))
        })
        .collect();
    let projected_ty = |run: &Run<'_>, id: &str| run.projected.get(id).map(|c| c.ty.clone());
    let is_page_edge = |run: &Run<'_>, ty: &str, from: &str, to: &str| {
        ty == "part_of"
            && projected_ty(run, from).as_deref() == Some("document_page")
            && projected_ty(run, to).as_deref() == Some("document_page")
    };
    let part_of: Vec<(String, String)> = input
        .edges
        .iter()
        .filter(|e| {
            is_page_edge(
                run,
                &e.edge_type,
                &run.resolve(&e.from),
                &run.resolve(&e.to),
            )
        })
        .map(|e| (run.resolve(&e.from), run.resolve(&e.to)))
        .collect();

    let cited = dedup(
        pages
            .iter()
            .flat_map(|(_, _, _, p)| parse_citations(&p.body).0),
    );
    let mut known: HashMap<String, (String, String)> = HashMap::new();
    if !cited.is_empty() {
        for c in load_heads(run.conn, run.pid, &cited)? {
            known.insert(c.id.clone(), (c.ty, c.lifecycle));
        }
        for id in &cited {
            if let (Some(now), true) = (run.projected.get(id), known.contains_key(id)) {
                known.insert(id.clone(), (now.ty.clone(), now.lifecycle.clone()));
            }
        }
    }
    let mut derived: HashSet<String> = HashSet::new();
    let page_ids: Vec<String> = pages.iter().map(|p| p.0.clone()).collect();
    if !page_ids.is_empty() {
        for e in load_edge_heads(run.conn, run.pid, &page_ids, true, true)? {
            if e.ty == "derived_from" && page_ids.contains(&e.from_id) {
                derived.insert(format!("{}>{}", e.from_id, e.to_id));
            }
        }
        for e in input.edges.iter().filter(|e| e.edge_type == "derived_from") {
            derived.insert(format!("{}>{}", run.resolve(&e.from), run.resolve(&e.to)));
        }
    }
    for (id, field, item, page) in &pages {
        for problem in document_page_problems(&page.properties) {
            run.push("INVALID_DOCUMENT_PAGE", &problem, Some(*item));
        }
        let (ids, malformed) = parse_citations(&page.body);
        for token in malformed {
            run.push(
                "INVALID_CITATION",
                &format!("Citation \"[[cite:{token}]]\" must hold a node UUID. A node created in this contribution has no id yet: cite it by revising the page after this contribution applies."),
                Some(*item),
            );
        }
        let mut missing: Vec<String> = Vec::new();
        for cite in &ids {
            match known.get(cite) {
                None => run.push(
                    "INVALID_CITATION",
                    &format!("Cited node {cite} does not exist in this project."),
                    Some(*item),
                ),
                Some((_, lc)) if lc != "active" => run.push(
                    "INVALID_CITATION",
                    &format!("Cited node {cite} is {lc}, not active."),
                    Some(*item),
                ),
                Some((ty, _)) if ty == "document_page" => {
                    run.push(
                        "INVALID_CITATION",
                        &format!(
                            "Cited node {cite} is a document page; cite knowledge nodes only."
                        ),
                        Some(*item),
                    );
                }
                Some(_) if !derived.contains(&format!("{id}>{cite}")) => missing.push(cite.clone()),
                Some(_) => {}
            }
        }
        if !missing.is_empty() {
            warnings.push(warning(
                "CITATION_EDGE_MISSING",
                format!(
                    "Page cites {} node(s) without a derived_from edge from the page: {}. Add derived_from edges so graph traversal finds the page.",
                    missing.len(),
                    missing.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                ),
                field,
                *item,
            ));
        }
        let uncited = uncited_paragraphs(&page.body);
        if !uncited.is_empty() {
            warnings.push(warning(
                "UNCITED_PARAGRAPH",
                format!(
                    "{} paragraph(s) state no citation: {}. Cite a knowledge node with [[cite:<node-uuid>]] after each factual paragraph.",
                    uncited.len(),
                    uncited.iter().take(3).map(|(i, t)| format!("#{i} \"{t}\"")).collect::<Vec<_>>().join("; ")
                ),
                field,
                *item,
            ));
        }
    }

    // Depth (a subpage has no subpages) and caps, over the final state of the touched documents.
    let docs = dedup(
        pages
            .iter()
            .map(|p| js_string(p.3.properties.get("document"))),
    );
    if docs.is_empty() && part_of.is_empty() {
        return Ok(warnings);
    }
    let mut in_doc: Vec<(String, String)> = query_all(
        run.conn,
        "SELECT n.id, json_extract(n.properties,'$.document') FROM graph_node_heads h
         JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
         WHERE h.project_id=:pid AND n.type='document_page' AND n.lifecycle='active'
           AND json_extract(n.properties,'$.document') IN (SELECT value FROM json_each(:docs))",
        &vec![(":pid", text(run.pid)), (":docs", list(Some(&docs)))],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?;
    for (id, _, _, page) in &pages {
        let d = js_string(page.properties.get("document"));
        match in_doc.iter_mut().find(|(i, _)| i == id) {
            Some(x) => x.1 = d,
            None => in_doc.push((id.clone(), d)),
        }
    }
    let relevant = dedup(
        in_doc
            .iter()
            .map(|(i, _)| i.clone())
            .chain(part_of.iter().flat_map(|(c, p)| [c.clone(), p.clone()])),
    );
    let links = query_all(
        run.conn,
        "SELECT e.id, e.from_id, e.to_id FROM graph_edge_heads h JOIN graph_edges e ON e.project_id=h.project_id AND e.id=h.id AND e.revision=h.revision
         WHERE e.project_id=:pid AND e.type='part_of' AND e.lifecycle='active'
           AND (e.from_id IN (SELECT value FROM json_each(:ids)) OR e.to_id IN (SELECT value FROM json_each(:ids)))
           AND EXISTS (SELECT 1 FROM graph_node_heads fh JOIN graph_nodes f ON f.project_id=fh.project_id AND f.id=fh.id AND f.revision=fh.revision
                       WHERE fh.project_id=e.project_id AND fh.id=e.from_id AND f.type='document_page')
           AND EXISTS (SELECT 1 FROM graph_node_heads th JOIN graph_nodes t ON t.project_id=th.project_id AND t.id=th.id AND t.revision=th.revision
                       WHERE th.project_id=e.project_id AND th.id=e.to_id AND t.type='document_page')",
        &vec![(":pid", text(run.pid)), (":ids", list(Some(&relevant)))],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
    )?;
    let revised: HashSet<&str> = input
        .edge_revisions
        .iter()
        .map(|e| e.edge_id.as_str())
        .collect();
    let mut parent_of: HashMap<String, String> = HashMap::new();
    for (id, from, to) in links {
        if !revised.contains(id.as_str()) {
            parent_of.insert(from, to);
        }
    }
    for (c, p) in &part_of {
        parent_of.insert(c.clone(), p.clone());
    }
    for (i, e) in input.edges.iter().enumerate() {
        let (child, parent) = (run.resolve(&e.from), run.resolve(&e.to));
        if is_page_edge(run, &e.edge_type, &child, &parent)
            && (parent_of.contains_key(&parent) || parent_of.values().any(|v| *v == child))
        {
            run.push(
                "INVALID_RELATION",
                "Document pages nest one level: a subpage cannot have subpages.",
                Some(i),
            );
        }
    }
    for doc in &docs {
        let members: Vec<&String> = in_doc
            .iter()
            .filter(|(_, d)| d == doc)
            .map(|(i, _)| i)
            .collect();
        let top = members
            .iter()
            .filter(|id| !parent_of.contains_key(**id))
            .count();
        let first = pages
            .iter()
            .find(|p| js_string(p.3.properties.get("document")) == *doc);
        let (field, item) = first.map_or(("nodes", 0), |p| (p.1, p.2));
        if top > MAX_PAGES {
            warnings.push(warning(
                "DOCUMENT_PAGE_CAP",
                format!("Document \"{doc}\" has {top} top-level pages; the convention allows {MAX_PAGES}. Merge pages or move some under a parent."),
                field,
                item,
            ));
        }
        let mut children: Vec<(String, usize)> = Vec::new();
        for id in &members {
            if let Some(parent) = parent_of.get(*id) {
                match children.iter_mut().find(|(p, _)| p == parent) {
                    Some(c) => c.1 += 1,
                    None => children.push((parent.clone(), 1)),
                }
            }
        }
        for (parent, count) in children {
            if count > MAX_PAGES {
                warnings.push(warning(
                    "DOCUMENT_PAGE_CAP",
                    format!("Page {parent} of document \"{doc}\" has {count} subpages; the convention allows {MAX_PAGES}."),
                    field,
                    item,
                ));
            }
        }
    }
    Ok(warnings)
}

/// Non-blocking authoring guidance (guide.ts). Never affects whether a contribution applies.
fn authoring_warnings(
    run: &Run<'_>,
    input: &Contribution,
    explicit: usize,
    new_nodes: &[(&NodeInput, String)],
    old_edges: &HashMap<String, CurEdge>,
) -> GResult<Vec<Value>> {
    let mut out = Vec::new();
    let touched: HashSet<String> = input
        .edges
        .iter()
        .flat_map(|e| [run.resolve(&e.from), run.resolve(&e.to)])
        .collect();
    for (i, (node, id)) in new_nodes.iter().enumerate() {
        if !is_knowledge_type(&node.node_type) && node.node_type != "document_page" {
            continue;
        }
        if !touched.contains(id) {
            out.push(warning(
                "ORPHAN_NODE",
                format!(
                    "New {} \"{}\" has no edge in this contribution. Link it to an existing node with a specific relation (answers, implements, tests, part_of, supports, supersedes...).",
                    node.node_type, node.title
                ),
                "nodes",
                i,
            ));
        }
        if node.node_type != "document_page"
            && !status_in_vocabulary(&node.node_type, node.status.as_deref())
        {
            out.push(warning(
                "STATUS_UNKNOWN",
                format!(
                    "Status \"{}\" is not in the {} vocabulary: {}.",
                    node.status.as_deref().unwrap_or("undefined"),
                    node.node_type,
                    vocabulary(&node.node_type).unwrap_or(&[]).join(", ")
                ),
                "nodes",
                i,
            ));
        }
    }
    for (i, rev) in input.revisions.iter().enumerate() {
        if let (Some(after), Some(status)) =
            (run.projected.get(&rev.node_id), rev.status.as_deref())
        {
            if is_knowledge_type(&after.ty) && !status_in_vocabulary(&after.ty, Some(status)) {
                out.push(warning(
                    "STATUS_UNKNOWN",
                    format!(
                        "Status \"{status}\" is not in the {} vocabulary: {}.",
                        after.ty,
                        vocabulary(&after.ty).unwrap_or(&[]).join(", ")
                    ),
                    "revisions",
                    i,
                ));
            }
        }
    }
    let weak = |out: &mut Vec<Value>,
                field: &str,
                i: usize,
                ty: Option<&str>,
                from: Option<&str>,
                to: Option<&str>| {
        if ty != Some("mentions") {
            return;
        }
        let (Some(from), Some(to)) = (from, to) else {
            return;
        };
        if let (Some(f), Some(t)) = (
            run.projected.get(&run.resolve(from)),
            run.projected.get(&run.resolve(to)),
        ) {
            if is_knowledge_type(&f.ty) && is_knowledge_type(&t.ty) {
                out.push(warning(
                    "WEAK_RELATION",
                    format!(
                        "\"mentions\" between {} and {} is weak. Prefer a specific relation: answers, implements, tests, part_of, supports, contradicts, depends_on, derived_from or supersedes.",
                        f.ty, t.ty
                    ),
                    field,
                    i,
                ));
            }
        }
    };
    for (i, e) in input.edges.iter().enumerate() {
        weak(
            &mut out,
            "edges",
            i,
            Some(&e.edge_type),
            Some(&e.from),
            Some(&e.to),
        );
    }
    for (i, e) in input.edge_revisions.iter().take(explicit).enumerate() {
        weak(
            &mut out,
            "edgeRevisions",
            i,
            e.edge_type.as_deref(),
            e.from.as_deref(),
            e.to.as_deref(),
        );
    }
    out.extend(link_warnings(run, input, explicit, new_nodes, old_edges)?);
    Ok(out)
}

struct Rel<'a> {
    /// `None` for a relation a merge moved: it counts, but the author did not write it.
    at: Option<(&'static str, usize)>,
    ty: &'a str,
    from: String,
    to: String,
}

/// Warnings for links that keep the graph poorly connected, on the state after the contribution.
fn link_warnings(
    run: &Run<'_>,
    input: &Contribution,
    explicit: usize,
    new_nodes: &[(&NodeInput, String)],
    old_edges: &HashMap<String, CurEdge>,
) -> GResult<Vec<Value>> {
    let note = |ty: &str| ["status_update", "handoff_note"].contains(&ty);
    let mut rels: Vec<Rel<'_>> = Vec::new();
    for (i, e) in input.edge_revisions.iter().enumerate() {
        let Some(old) = old_edges.get(&e.edge_id) else {
            continue;
        };
        if e.lifecycle.as_deref().unwrap_or(&old.lifecycle) == "active" {
            rels.push(Rel {
                at: (i < explicit).then_some(("edgeRevisions", i)),
                ty: e.edge_type.as_deref().unwrap_or(&old.ty),
                from: run.resolve(e.from.as_deref().unwrap_or(&old.from_id)),
                to: run.resolve(e.to.as_deref().unwrap_or(&old.to_id)),
            });
        }
    }
    // Moved relations first, so an authored copy of one is the repeat.
    rels.sort_by_key(|r| r.at.is_some());
    rels.extend(input.edges.iter().enumerate().map(|(i, e)| Rel {
        at: Some(("edges", i)),
        ty: &e.edge_type,
        from: run.resolve(&e.from),
        to: run.resolve(&e.to),
    }));

    let mut out = Vec::new();
    for (i, (node, id)) in new_nodes.iter().enumerate() {
        if !is_knowledge_type(&node.node_type) || note(&node.node_type) {
            continue;
        }
        let mut others = rels
            .iter()
            .filter_map(|r| match (r.from == *id, r.to == *id) {
                (true, _) => Some(&r.to),
                (_, true) => Some(&r.from),
                _ => None,
            })
            .peekable();
        if others.peek().is_some()
            && others.all(|o| run.projected.get(o).is_some_and(|n| note(&n.ty)))
        {
            out.push(warning(
                "NOTE_ONLY_LINK",
                format!(
                    "New {} \"{}\" is linked only to status or handoff notes, and that link disappears with the next note. Link it to a lasting node too.",
                    node.node_type, node.title
                ),
                "nodes",
                i,
            ));
        }
    }

    let knowledge: Vec<(&Rel<'_>, &Cur, &Cur)> = rels
        .iter()
        .filter_map(|r| {
            let (f, t) = (run.projected.get(&r.from)?, run.projected.get(&r.to)?);
            (is_knowledge_type(&f.ty) && is_knowledge_type(&t.ty)).then_some((r, f, t))
        })
        .collect();
    if knowledge.is_empty() {
        return Ok(out);
    }
    let ends = dedup(
        knowledge
            .iter()
            .flat_map(|(r, _, _)| [r.from.clone(), r.to.clone()]),
    );
    let stored = load_edge_heads(run.conn, run.pid, &ends, true, true)?;
    let revised: HashSet<&str> = input
        .edge_revisions
        .iter()
        .map(|e| e.edge_id.as_str())
        .collect();
    let mut seen: HashSet<(&str, &str, &str)> = stored
        .iter()
        .filter(|e| !revised.contains(e.id.as_str()))
        .map(|e| (e.ty.as_str(), e.from_id.as_str(), e.to_id.as_str()))
        .collect();
    for (rel, from, to) in knowledge {
        let repeated = !seen.insert((rel.ty, &rel.from, &rel.to));
        let Some((field, item)) = rel.at else {
            continue;
        };
        if repeated {
            out.push(warning(
                "REPEATED_RELATION",
                format!(
                    "An active \"{}\" relation between these two nodes already exists.",
                    rel.ty
                ),
                field,
                item,
            ));
        }
        if rel.ty == "supersedes" {
            if from.ty == "decision" && to.ty == "decision" && to.lifecycle == "active" {
                out.push(warning(
                    "SUPERSEDED_STILL_ACTIVE",
                    format!(
                        "Decision \"{}\" is superseded but stays active. Retire it in the same contribution, or use \"amends\" if only part of it was replaced.",
                        to.title
                    ),
                    field,
                    item,
                ));
            }
        } else if let Some(end) = [from, to].into_iter().find(|n| n.lifecycle != "active") {
            out.push(warning(
                "INACTIVE_TARGET",
                format!(
                    "\"{}\" is {}, not active. Link to the node that replaced it.",
                    end.title, end.lifecycle
                ),
                field,
                item,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod probe_tests {
    //! The in-memory duplicate probe against the former SQL scan, on bulk-seeded TempDir-free
    //! in-memory databases (no user data).
    use super::*;
    use crate::graph::test_seed::{code_title, seed, seed_id, seed_rows, Rng, SeedRow};
    use crate::migrate::migrate;
    use cboard_core::text::similarity;

    const PID: &str = "019a4000-0000-7000-8000-0000000000aa";
    const ACTOR: &str = "019a4000-0000-7000-8000-0000000000bb";

    fn db() -> Db {
        let db = Db::open_in_memory().unwrap();
        migrate(&db).unwrap();
        db.writer()
            .execute(
                "INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?2)",
                (PID, ACTOR),
            )
            .unwrap();
        db
    }

    fn row(id: &str, ty: &str, title: &str, aliases: &[&str], lifecycle: &str) -> SeedRow {
        SeedRow {
            id: id.into(),
            ty: ty.into(),
            title: title.into(),
            aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
            lifecycle: lifecycle.into(),
            body: String::new(),
            properties: None,
            namespace: None,
        }
    }

    fn probe(key: &str, id: &str, ty: &str, title: &str, aliases: &[&str]) -> Probe {
        Probe {
            key: key.into(),
            ty: ty.into(),
            title: title.into(),
            aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
            id: id.into(),
        }
    }

    fn both(db: &Db, probes: &[Probe]) -> HashSet<String> {
        let conn = db.writer();
        let fast = duplicate_probes(&conn, PID, probes).unwrap();
        let reference = duplicate_probes_sql(&conn, PID, probes).unwrap();
        assert_eq!(
            fast, reference,
            "the in-memory probe differs from the SQL scan"
        );
        fast
    }

    #[test]
    fn the_size_window_is_exact_at_the_threshold() {
        // One word of n distinct letters has n+1 trigrams; " zq" adds 3 more.
        let pairs = [
            ("abcdefghijklmnopqrstu", 22.0 / 25.0, false), // exactly 0.88: f32 rounds below
            ("abcdefghijklmnopqrstuv", 23.0 / 26.0, true),
            ("abcdefghijklmnopqrst", 21.0 / 24.0, false),
        ];
        for (word, ratio, hit) in pairs {
            let longer = format!("{word} zq");
            let s = similarity(word, &longer);
            let names = Names::new("claim", word, &[]);
            assert_eq!(names.similar(&trigrams(&longer)), hit, "{word}");
            assert!((s - ratio).abs() < 1e-6, "{word}: {s}");
            assert_eq!(s >= PROBABLE_DUPLICATE, hit, "{word}: {s}");
        }
    }

    #[test]
    fn crafted_probes_match_the_sql_scan() {
        let db = db();
        let x = seed_id(9, 7);
        let y = seed_id(9, 8);
        let z = seed_id(9, 10);
        let crafted = vec![
            row(&seed_id(9, 1), "symbol", "Exact Match Title", &[], "active"),
            row(
                &seed_id(9, 2),
                "symbol",
                "Something Else Entirely",
                &["Alias Name One"],
                "active",
            ),
            row(
                &seed_id(9, 3),
                "symbol",
                "abcdefghijklmnopqrstu",
                &[],
                "active",
            ),
            row(
                &seed_id(9, 4),
                "claim",
                "abcdefghijklmnopqrstuv",
                &[],
                "active",
            ),
            row(
                &seed_id(9, 5),
                "module",
                "abcdefghijklmnopqrst",
                &[],
                "active",
            ),
            row(
                &seed_id(9, 6),
                "symbol",
                "Retired Symbol Name",
                &[],
                "superseded",
            ),
            row(&x, "symbol", "Self Only Title", &[], "active"),
            row(&y, "symbol", "Shared Title", &[], "active"),
            row(&seed_id(9, 9), "symbol", "Shared Title", &[], "active"),
            row(&z, "symbol", "unique self similar", &[], "active"),
            // Upper side of the size window: the stored head is the longer title.
            row(
                &seed_id(9, 11),
                "file",
                "abcdefghijklmnopqrstuv zq",
                &[],
                "active",
            ),
            row(
                &seed_id(9, 12),
                "question",
                "abcdefghijklmnopqrstu zq",
                &[],
                "active",
            ),
        ];
        db.write(|c| seed_rows(c, PID, ACTOR, &crafted)).unwrap();
        let fresh = "019a4000-0000-7000-8000-00000000ffff";
        let probes = vec![
            probe("exact", fresh, "symbol", "exact   MATCH title", &[]),
            probe("row-alias", fresh, "symbol", "alias name one", &[]),
            probe(
                "probe-alias",
                fresh,
                "symbol",
                "zzz",
                &["something else entirely"],
            ),
            probe("at-0.88", fresh, "symbol", "abcdefghijklmnopqrstu zq", &[]),
            probe("above", fresh, "claim", "abcdefghijklmnopqrstuv zq", &[]),
            probe("below", fresh, "module", "abcdefghijklmnopqrst zq", &[]),
            probe("other-type", fresh, "claim", "Exact Match Title", &[]),
            probe("superseded", fresh, "symbol", "retired symbol name", &[]),
            probe("self-only", &x, "symbol", "Self Only Title", &[]),
            probe("self-and-other", &y, "symbol", "Shared Title", &[]),
            probe("self-similar", &z, "symbol", "unique self similar x", &[]),
            probe(
                "longer-row-above",
                fresh,
                "file",
                "abcdefghijklmnopqrstuv",
                &[],
            ),
            probe(
                "longer-row-at-0.88",
                fresh,
                "question",
                "abcdefghijklmnopqrstu",
                &[],
            ),
        ];
        let mut hits: Vec<String> = both(&db, &probes).into_iter().collect();
        hits.sort();
        assert_eq!(
            hits,
            [
                "above",
                "exact",
                "longer-row-above",
                "probe-alias",
                "row-alias",
                "self-and-other",
                "superseded"
            ]
        );
    }

    #[test]
    fn random_probes_match_the_sql_scan() {
        let db = db();
        let info = db.write(|c| seed(c, PID, ACTOR, 1_000, 42)).unwrap();
        let mut rng = Rng::new(7);
        let probes: Vec<Probe> = (0..200)
            .map(|i| {
                let pick = (rng.next() % info.titles.len() as u64) as usize;
                let (title, id) = match i % 5 {
                    // An existing title as a new node: a duplicate.
                    0 => (
                        info.titles[pick].clone(),
                        format!("019a4000-0000-7000-8000-{i:012x}"),
                    ),
                    // An existing node revised with its own title: never its own duplicate.
                    1 => (info.titles[pick].clone(), info.ids[pick].clone()),
                    // Same path and symbol, another hash.
                    2 => {
                        let base = info.titles[pick].rsplit_once(' ').unwrap().0.to_owned();
                        (
                            format!("{base} [{:016x}]", rng.next()),
                            format!("019a4000-0000-7000-8000-{i:012x}"),
                        )
                    }
                    // A small edit of an existing title.
                    3 => (
                        format!("{}x", info.titles[pick]),
                        format!("019a4000-0000-7000-8000-{i:012x}"),
                    ),
                    _ => (
                        code_title(&mut rng),
                        format!("019a4000-0000-7000-8000-{i:012x}"),
                    ),
                };
                probe(&format!("p{i}"), &id, "symbol", &title, &[])
            })
            .collect();
        let hits = both(&db, &probes);
        // Both outcomes occur, so the comparison is not vacuous.
        assert!(hits.len() >= 40 && hits.len() < 200, "{}", hits.len());
    }

    #[test]
    fn random_word_titles_and_aliases_match_the_sql_scan() {
        // Short titles from a small vocabulary, so that many share most of their trigrams and land on
        // both sides of the threshold; some have no trigrams at all.
        const VOCABULARY: &[&str] = &[
            "Graph",
            "graphs",
            "sync",
            "Synced",
            "a",
            "I",
            "PR",
            "#275",
            "node",
            "nodes",
            "relay",
            "storage",
            "Überblick",
            "日本語",
            "—",
            "ﬁle",
            "2026-12-26",
            "merge",
        ];
        fn title(rng: &mut Rng) -> String {
            let words = 1 + rng.next() % 9;
            let words: Vec<&str> = (0..words).map(|_| rng.pick(VOCABULARY)).collect();
            words.join(" ")
        }
        const TYPES: &[&str] = &["claim", "task"];
        const LIFECYCLES: &[&str] = &["active", "superseded", "withdrawn"];
        let db = db();
        let mut rng = Rng::new(275);
        let rows: Vec<SeedRow> = (0..600)
            .map(|i| {
                let alias = title(&mut rng);
                let aliases = [alias.as_str()];
                let aliases = if i % 4 == 0 { &aliases[..] } else { &[] };
                let ty = rng.pick(TYPES);
                let lifecycle = rng.pick(LIFECYCLES);
                row(&seed_id(1, i), ty, &title(&mut rng), aliases, lifecycle)
            })
            .collect();
        db.write(|c| seed_rows(c, PID, ACTOR, &rows)).unwrap();
        let probes: Vec<Probe> = (0..600)
            .map(|i| {
                let stored = &rows[(rng.next() % rows.len() as u64) as usize];
                let edited = format!("{} {}", stored.title, rng.pick(VOCABULARY));
                let (id, title) = match i % 3 {
                    0 => (seed_id(2, i), title(&mut rng)),
                    1 => (seed_id(2, i), edited),
                    _ => (stored.id.clone(), edited),
                };
                let alias = [VOCABULARY[i % VOCABULARY.len()]];
                let aliases = if i % 7 == 0 { &alias[..] } else { &[] };
                probe(&format!("p{i}"), &id, rng.pick(TYPES), &title, aliases)
            })
            .collect();
        let hits = both(&db, &probes);
        assert!(hits.len() >= 100 && hits.len() <= 500, "{}", hits.len());
        let by_similarity = probes.iter().filter(|p| {
            let name = norm_title(&p.title);
            hits.contains(&p.key)
                && p.aliases.is_empty()
                && !rows.iter().any(|r| {
                    norm_title(&r.title) == name || r.aliases.iter().any(|a| norm_title(a) == name)
                })
        });
        let by_similarity = by_similarity.count();
        assert!(by_similarity >= 20, "{by_similarity}");
    }

    #[test]
    fn the_index_compares_few_titles_and_misses_none() {
        let db = db();
        let rows = 2_000;
        let info = db.write(|c| seed(c, PID, ACTOR, rows, 11)).unwrap();
        let mut rng = Rng::new(99);
        let id = |i: usize| format!("019a4000-0000-7000-8000-{i:012x}");
        let fresh: Vec<Probe> = (0..100)
            .map(|i| {
                let title = code_title(&mut rng);
                probe(&format!("p{i}"), &id(i), "symbol", &title, &[])
            })
            .collect();
        let (hits, compared) = duplicate_probes_counted(&db.writer(), PID, &fresh).unwrap();
        assert!(hits.is_empty(), "fresh titles are not duplicates");
        // Every title shares its path trigrams with most others; a scan compares all 200,000 pairs.
        let all = fresh.len() * rows;
        assert!(compared * 20 < all, "compared {compared} of {all}");

        // Prefixes of stored titles: all are probable duplicates, with the stored title the longer.
        let prefixes: Vec<Probe> = info.titles[..20]
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let title = &t[..t.len() - 3];
                probe(&format!("q{i}"), &id(900 + i), "symbol", title, &[])
            })
            .collect();
        assert_eq!(both(&db, &prefixes).len(), prefixes.len());
    }

    #[test]
    fn the_index_follows_retitled_superseded_merged_and_withdrawn_nodes() {
        let db = db();
        let ids: Vec<String> = (0..5).map(|i| seed_id(3, i)).collect();
        let titles = [
            "Retitled node about relays",
            "Superseded node about storage",
            "Merged node about documents",
            "Withdrawn node about notebooks",
            "Merge target for everything else",
        ];
        let rows: Vec<SeedRow> = (ids.iter().zip(titles))
            .map(|(id, t)| row(id, "claim", t, &[], "active"))
            .collect();
        db.write(|c| seed_rows(c, PID, ACTOR, &rows)).unwrap();
        let new_title = "Completely different heading";
        let hits = || {
            let fresh = seed_id(4, 0);
            let mut probes: Vec<Probe> = (titles.iter().enumerate())
                .map(|(i, t)| probe(&format!("t{i}"), &fresh, "claim", &format!("{t}s"), &[]))
                .collect();
            probes.push(probe("new", &fresh, "claim", new_title, &[]));
            let mut hits: Vec<String> = both(&db, &probes).into_iter().collect();
            hits.sort();
            hits
        };
        assert_eq!(hits(), ["t0", "t1", "t2", "t3", "t4"]);

        let revise = |i: usize, change: Value| {
            let mut rev = json!({"nodeId": ids[i], "expectedRevision": 1, "reason": "test",
                                 "provenance": [{"kind": "url", "ref": "https://example.org/x"}]});
            for (k, v) in change.as_object().unwrap() {
                rev[k] = v.clone();
            }
            let scopes = vec!["graph:contribute".to_owned()];
            let who = Contributor {
                project_id: PID,
                actor_id: ACTOR,
                scopes: &scopes,
                can_publish: true,
            };
            let r = submit_contribution(
                &db,
                Timestamp::from_unix_ms(1_800_000_000_000),
                &cboard_core::seams::SystemIdGen,
                &who,
                &json!({"contributionId": format!("revise-{i}"), "revisions": [rev]}),
            )
            .unwrap();
            assert_eq!(r["status"], "applied", "{r}");
        };
        // Only the current title counts: the old one is free again.
        revise(0, json!({"title": new_title}));
        assert_eq!(hits(), ["new", "t1", "t2", "t3", "t4"]);
        // Inactive nodes keep their names.
        revise(1, json!({"lifecycle": "superseded"}));
        revise(2, json!({"lifecycle": "merged_into", "mergedInto": ids[4]}));
        revise(3, json!({"lifecycle": "withdrawn"}));
        assert_eq!(hits(), ["new", "t1", "t2", "t3", "t4"]);
    }

    #[test]
    fn a_200_node_contribution_on_a_seeded_graph_applies_in_bounded_time() {
        let db = db();
        db.write(|c| seed(c, PID, ACTOR, 3_000, 5)).unwrap();
        let mut rng = Rng::new(123);
        let nodes: Vec<Value> = (0..200)
            .map(|_| {
                json!({"type": "symbol", "title": code_title(&mut rng), "body": "",
                            "provenance": [{"kind": "url", "ref": "https://example.org/x"}]})
            })
            .collect();
        let scopes = vec!["graph:contribute".to_owned(), "graph:context".to_owned()];
        let who = Contributor {
            project_id: PID,
            actor_id: ACTOR,
            scopes: &scopes,
            can_publish: true,
        };
        let start = std::time::Instant::now();
        let r = submit_contribution(
            &db,
            Timestamp::from_unix_ms(1_800_000_000_000),
            &cboard_core::seams::SystemIdGen,
            &who,
            &json!({"contributionId": "big", "nodes": nodes}),
        )
        .unwrap();
        assert_eq!(r["status"], "applied", "{r}");
        // A coarse guard only (debug builds, four CI platforms): the deterministic check is the
        // comparison count above.
        assert!(
            start.elapsed() < std::time::Duration::from_secs(30),
            "{:?}",
            start.elapsed()
        );
    }
}
