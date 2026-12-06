//! Read-only gap report over head revisions of active knowledge nodes (health.ts).

use super::documents::load_documents;
use super::read::Reader;
use super::visibility::{hand_written, marked};
use super::*;
use cboard_core::{
    graph::registry::{knowledge_types, vocabulary, OPEN_STATUSES, STALE_OPEN_TYPES},
    time::Timestamp,
};
use serde_json::json;

const EXAMPLES: usize = 5;
const STALE_DAYS: i64 = 7;

struct K {
    id: String,
    ty: String,
    title: String,
    status: Option<String>,
    created_at: String,
}

fn bucket(rows: &[&K]) -> Value {
    json!({
        "count": rows.len(),
        "examples": rows.iter().take(EXAMPLES).map(|k| json!({"id": k.id, "type": k.ty, "title": k.title, "status": k.status})).collect::<Vec<_>>(),
    })
}

impl Reader<'_> {
    /// `now` is the reference clock (graph rows are append-only, so tests inject it).
    pub fn health(&self, now: Timestamp) -> GResult<Value> {
        self.read(false, |s| {
            let types: Vec<String> = knowledge_types().iter().map(|t| (*t).to_owned()).collect();
            let hw = hand_written("n", "(SELECT layer FROM graph_node_types WHERE type=n.type)");
            let mk = marked("n");
            let mut ks = s.rows(
                &format!(
                    "SELECT n.id, n.type, n.title, n.status, n.created_at FROM graph_node_heads h
                     JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
                     WHERE n.project_id=:pid AND n.lifecycle='active' AND n.type IN (SELECT value FROM json_each(:types))
                       AND (:ctx OR ({hw} AND {mk}))"
                ),
                vec![(":types", list(Some(&types)))],
                |r| Ok(K { id: r.get(0)?, ty: r.get(1)?, title: r.get(2)?, status: r.get(3)?, created_at: r.get(4)? }),
            )?;
            ks.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
            let linked: std::collections::HashSet<String> = s
                .rows(
                    "SELECT e.from_id FROM graph_edge_heads h JOIN graph_edges e ON e.project_id=h.project_id AND e.id=h.id AND e.revision=h.revision
                       WHERE e.project_id=:pid AND e.lifecycle='active'
                     UNION SELECT e.to_id FROM graph_edge_heads h JOIN graph_edges e ON e.project_id=h.project_id AND e.id=h.id AND e.revision=h.revision
                       WHERE e.project_id=:pid AND e.lifecycle='active'",
                    vec![],
                    |r| Ok(r.get::<_, String>(0)?),
                )?
                .into_iter()
                .collect();
            let cutoff = Timestamp::from_unix_ms(now.unix_ms() - STALE_DAYS * 86_400_000).to_string();
            let orphans: Vec<&K> = ks.iter().filter(|k| !linked.contains(&k.id)).collect();
            let stale_open: Vec<&K> = ks
                .iter()
                .filter(|k| {
                    STALE_OPEN_TYPES.contains(&k.ty.as_str())
                        && k.status.as_deref().is_some_and(|st| OPEN_STATUSES.contains(&st))
                        && k.created_at < cutoff
                })
                .collect();
            // One active node per type is normal; report the older extra ones (to supersede).
            let handoffs: Vec<&K> = ks
                .iter()
                .filter(|k| {
                    ["status_update", "handoff_note"].contains(&k.ty.as_str())
                        && ks.iter().any(|n| n.ty == k.ty && (&n.created_at, &n.id) > (&k.created_at, &k.id))
                })
                .collect();
            let unknown: Vec<&K> = ks
                .iter()
                .filter(|k| match (k.status.as_deref(), vocabulary(&k.ty)) {
                    (Some(st), Some(v)) if !st.is_empty() => !v.contains(&st),
                    _ => false,
                })
                .collect();
            let docs = load_documents(s)?;
            let stale_pages: Vec<Value> = docs
                .docs
                .iter()
                .flat_map(|d| {
                    d.pages.iter().filter(|p| !p.stale.is_empty()).map(|p| json!({"id": p.id, "title": p.title, "document": d.slug, "changed": p.stale.len()}))
                })
                .collect();
            Ok(json!({
                "revision": s.revision,
                "stalePages": {"count": stale_pages.len(), "examples": stale_pages.iter().take(EXAMPLES).collect::<Vec<_>>()},
                "orphans": bucket(&orphans),
                "staleOpen": bucket(&stale_open),
                "activeHandoffs": bucket(&handoffs),
                "unknownStatus": bucket(&unknown),
            }))
        })
    }
}
