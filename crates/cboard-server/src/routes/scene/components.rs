//! What a scene read says about components (#411): the mains, which may be on other pages, and
//! the list a person can place from. Two queries a read, however many copies the page has.

use crate::mcp::tools_scene::{row_json, COLUMNS};
use cboard_core::{component::DELETED, scene::MAX_READ_ROWS};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Adds `component_nodes` (every main with its layers and what it sits in, apart from the rows
/// `nodes` already has) and `components` (`{id, title, page}` of those not deleted) to `body`.
pub(super) fn add(
    conn: &rusqlite::Connection,
    project: &str,
    body: &mut Value,
) -> rusqlite::Result<()> {
    // CROSS JOIN keeps the walk outermost (#332).
    let mut stmt = conn.prepare(&format!(
        "WITH RECURSIVE
           main(id) AS (SELECT node_id FROM scene_nodes
             WHERE project_id = ?1 AND kind = 'ComponentMaster' AND valid = 1),
           down(id) AS (SELECT id FROM main UNION
             SELECT n.node_id FROM down CROSS JOIN scene_nodes n
               ON n.project_id = ?1 AND n.parent_id = down.id),
           up(id) AS (SELECT id FROM main UNION
             SELECT n.parent_id FROM up CROSS JOIN scene_nodes n
               ON n.project_id = ?1 AND n.node_id = up.id WHERE n.parent_id IS NOT NULL)
         SELECT {COLUMNS} FROM scene_nodes WHERE project_id = ?1 AND valid = 1
           AND node_id IN (SELECT id FROM down UNION SELECT id FROM up)
         ORDER BY depth, parent_id, position LIMIT {MAX_READ_ROWS}"
    ))?;
    let rows: Vec<Value> = stmt
        .query_map([project], row_json)?
        .collect::<Result<_, _>>()?;
    if rows.len() >= MAX_READ_ROWS {
        body["truncated"] = Value::Bool(true);
    }
    let by_id: HashMap<&str, &Value> = rows
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?, r)))
        .collect();
    let page_of = |row: &Value| {
        let mut at = row;
        for _ in 0..rows.len() {
            match at["parent"].as_str().and_then(|p| by_id.get(p)) {
                Some(parent) => at = parent,
                None => break,
            }
        }
        (at["kind"] == "SpatialCanvas").then(|| at["id"].clone())
    };
    let components: Vec<Value> = rows
        .iter()
        .filter(|r| r["kind"] == "ComponentMaster" && r["meta"][DELETED] != true)
        .map(|r| json!({"id": r["id"], "title": r["title"], "page": page_of(r)}))
        .collect();
    let sent: HashSet<&str> = body["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n["id"].as_str())
        .collect();
    let extra: Vec<Value> = rows
        .iter()
        .filter(|r| r["id"].as_str().is_none_or(|id| !sent.contains(id)))
        .cloned()
        .collect();
    body["component_nodes"] = Value::Array(extra);
    body["components"] = Value::Array(components);
    Ok(())
}
