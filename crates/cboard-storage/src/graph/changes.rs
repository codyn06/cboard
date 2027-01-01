//! Recent graph changes by contribution, newest first (the app's "Changes" list).

use super::{
    read::{Reader, Session},
    visibility::public_visible,
    *,
};
use cboard_core::time::Timestamp;
use serde_json::{json, Map};

/// Nodes listed per entry; the rest are only counted.
pub const CHANGE_NODE_CAP: usize = 8;
/// Code-only contributions this close together are one code sync.
const SYNC_GAP_MS: i64 = 5 * 60 * 1000;

/// What one graph revision changed, as far as this reader can see.
struct Step {
    revision: i64,
    actor: String,
    created_at: String,
    total: i64,
    code: bool,
}

struct Entry {
    newest: Step,
    oldest_revision: i64,
    oldest_at: String,
    total: i64,
    revisions: Vec<i64>,
}

impl Entry {
    fn new(step: Step) -> Self {
        Self {
            oldest_revision: step.revision,
            oldest_at: step.created_at.clone(),
            total: step.total,
            revisions: vec![step.revision],
            newest: step,
        }
    }

    /// One sync writes many contributions in a row; they are one entry.
    fn takes(&self, older: &Step) -> bool {
        let ms = |s: &str| Timestamp::parse(s).map(Timestamp::unix_ms);
        self.newest.code
            && older.code
            && older.actor == self.newest.actor
            && matches!((ms(&self.oldest_at), ms(&older.created_at)),
                (Ok(a), Ok(b)) if a.saturating_sub(b) <= SYNC_GAP_MS)
    }

    fn take(&mut self, older: Step) {
        self.oldest_revision = older.revision;
        self.oldest_at = older.created_at;
        self.total += older.total;
        // Past the cap none are listed, so no more need remembering.
        if self.total <= CHANGE_NODE_CAP as i64 {
            self.revisions.push(older.revision);
        }
    }
}

/// SQL: the node row `g` of type row `t` is one this reader is shown. Without project context only
/// current heads count, so that nothing from before a node was made public is told.
fn shown() -> String {
    format!(
        "t.layer<>'documents' AND (:ctx OR (g.lifecycle='active'
           AND EXISTS (SELECT 1 FROM graph_node_heads h WHERE h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision)
           AND {}))",
        public_visible("g", "t")
    )
}

/// The newest revision below `:before` that wrote any node: one index seek.
const PREVIOUS: &str =
    "SELECT max(graph_revision) FROM graph_nodes WHERE project_id=:pid AND graph_revision<:before";

/// The same among current public nodes, which are all a reader without project context can see.
const PREVIOUS_PUBLIC: &str = "SELECT max(g.graph_revision) FROM graph_node_public mk
     CROSS JOIN graph_node_heads h ON h.project_id=mk.project_id AND h.id=mk.node_id
     CROSS JOIN graph_nodes g ON g.project_id=h.project_id AND g.id=h.id AND g.revision=h.revision
     WHERE mk.project_id=:pid AND g.graph_revision<:before";

fn step_sql() -> String {
    // CROSS JOIN keeps the revision index on the outside.
    format!(
        "SELECT count(*), sum(t.layer<>'project_context'), min(g.created_by), min(g.created_at)
         FROM graph_nodes g CROSS JOIN graph_node_types t ON t.type=g.type
         WHERE g.project_id=:pid AND g.graph_revision=:rev AND {}",
        shown()
    )
}

impl Reader<'_> {
    /// Up to `limit` entries older than the graph revision `cursor`. Contributions that changed no
    /// node this reader sees are left out; a run of code-only ones is one entry.
    pub fn recent_changes(&self, limit: i64, cursor: Option<&str>) -> GResult<Value> {
        bound(limit, 1, 50)?;
        let before =
            match cursor {
                None => i64::MAX,
                Some(c) => c.parse().ok().filter(|r| *r > 0).ok_or_else(|| {
                    GraphError::api(400, "invalid_cursor", "Invalid change cursor")
                })?,
            };
        self.read(false, |s| {
            let (mut entries, more) = entries(s, limit as usize, before)?;
            let items = entries
                .iter_mut()
                .map(|e| render(s, e))
                .collect::<GResult<Vec<_>>>()?;
            let mut out = json!({"revision": s.revision, "items": items});
            if let Some(last) = entries.last().filter(|_| more) {
                out["nextCursor"] = last.oldest_revision.to_string().into();
            }
            Ok(out)
        })
    }
}

/// The entries of one page and whether older ones exist.
fn entries(s: &Session<'_>, limit: usize, mut before: i64) -> GResult<(Vec<Entry>, bool)> {
    let previous = if s.ctx { PREVIOUS } else { PREVIOUS_PUBLIC };
    let step = step_sql();
    let mut out: Vec<Entry> = Vec::new();
    loop {
        let revision = s
            .rows(previous, vec![(":before", int(before))], |r| {
                Ok(r.get::<_, Option<i64>>(0)?)
            })?
            .pop()
            .flatten();
        let Some(revision) = revision else {
            return Ok((out, false));
        };
        before = revision;
        let found = s.rows(&step, vec![(":rev", int(revision))], |r| {
            let total: i64 = r.get(0)?;
            if total == 0 {
                return Ok(None);
            }
            Ok(Some(Step {
                revision,
                total,
                code: r.get::<_, i64>(1)? == 0,
                actor: r.get(2)?,
                created_at: r.get(3)?,
            }))
        })?;
        let Some(step) = found.into_iter().flatten().next() else {
            continue;
        };
        let full = out.len() == limit;
        match out.last_mut() {
            Some(last) if last.takes(&step) => last.take(step),
            _ if full => return Ok((out, true)),
            _ => out.push(Entry::new(step)),
        }
    }
}

fn render(s: &Session<'_>, e: &Entry) -> GResult<Value> {
    let cap = CHANGE_NODE_CAP as i64;
    // A long code sync is a count only.
    let mut nodes = Vec::new();
    if !e.newest.code || e.total <= cap {
        let sql = format!(
            "SELECT g.id, g.type, g.title, g.status, g.revision, g.lifecycle, g.reason, p.lifecycle, p.reason
             FROM graph_nodes g CROSS JOIN graph_node_types t ON t.type=g.type
             LEFT JOIN graph_nodes p ON p.project_id=g.project_id AND p.id=g.id AND p.revision=g.revision-1
             WHERE g.project_id=:pid AND g.graph_revision=:rev AND {}
             ORDER BY t.layer='project_context', g.row_id LIMIT {cap}",
            shown()
        );
        for revision in &e.revisions {
            nodes.extend(s.rows(&sql, vec![(":rev", int(*revision))], change_json)?);
        }
        nodes.truncate(CHANGE_NODE_CAP);
    }
    let mut out = json!({
        "revision": e.newest.revision,
        "createdAt": e.newest.created_at,
        "codeSync": e.newest.code,
        "total": e.total,
        "more": e.total - nodes.len() as i64,
        "nodes": nodes,
    });
    // Names are for members only.
    if s.ctx {
        if let Some(name) = actor_name(s, &e.newest.actor)? {
            out["by"] = name.into();
        }
    }
    Ok(out)
}

/// The token's label or the user's name; the local MCP agent has neither.
fn actor_name(s: &Session<'_>, actor: &str) -> GResult<Option<String>> {
    Ok(s.rows(
        "SELECT coalesce((SELECT label FROM agent_clients WHERE id=:actor),
                         (SELECT display_name FROM users WHERE id=:actor))",
        vec![(":actor", text(actor))],
        |r| Ok(r.get::<_, Option<String>>(0)?),
    )?
    .pop()
    .flatten())
}

fn change_json(r: &rusqlite::Row<'_>) -> GResult<Value> {
    let revision: i64 = r.get(4)?;
    let lifecycle: String = r.get(5)?;
    let reason: Option<String> = r.get(6)?;
    let was: Option<String> = r.get(7)?;
    let change = match lifecycle.as_str() {
        _ if revision == 1 => "created",
        now if was.as_deref() == Some(now) => "revised",
        "withdrawn" => "withdrawn",
        "superseded" => "superseded",
        "merged_into" => "merged",
        _ => "revised",
    };
    let mut m = Map::new();
    m.insert("id".into(), r.get::<_, String>(0)?.into());
    m.insert("type".into(), r.get::<_, String>(1)?.into());
    m.insert("title".into(), r.get::<_, String>(2)?.into());
    if let Some(status) = r.get::<_, Option<String>>(3)? {
        m.insert("status".into(), status.into());
    }
    m.insert("change".into(), change.into());
    // A revision without a reason keeps the previous row's text: that is not its own reason.
    if let Some(reason) =
        reason.filter(|x| revision > 1 && Some(x) != r.get(8).ok().flatten().as_ref())
    {
        m.insert("reason".into(), reason.into());
    }
    Ok(Value::Object(m))
}
