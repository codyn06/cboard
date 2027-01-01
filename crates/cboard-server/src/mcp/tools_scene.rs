//! Scene tools and resources: the human-editable layer (notebook, journal, canvas, studio) that
//! lives in each project's Loro scene document, separate from the agent graph. Reads use
//! the SQLite projection or the document; writes go through `SceneStore::write_ops` (atomic,
//! validated). Agents write with the AI-board permission (board:write + editor role). The author of a
//! node is not checked: people and agents share scene content (docs/product-definition.md, section 3).

mod components;
mod icons;
pub mod picture;

use super::tools_graph::{blocking, text, Args, Out};
use super::{ToolFail, WRAPPER_NOTICE};
use crate::{app::AppState, routes::search::scene_text_match};
use cboard_core::policy::{Action, Surface};
use cboard_core::{
    scene::{SceneError, SceneOp, MAX_OPS_PER_CALL},
    style::resolve,
};
use cboard_storage::access::{self, Principal};
use cboard_sync::scene::{design_tokens, node_json, styles_of};
use cboard_sync::scene_store::Origin;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const DEFAULT_QUERY_LIMIT: i64 = 50;
const MAX_QUERY_LIMIT: i64 = 200;
/// Nodes returned by `inspect_ui_frame` and the tree resource at most.
const MAX_SUBTREE: usize = 2000;

pub const RESOURCES: [(&str, &str, &str); 3] = [
    (
        "cboard://project/scene/tree",
        "Scene tree",
        "The open project's scene tree (notebooks, journal days, canvases, design frames) with kinds, titles and children.",
    ),
    (
        "cboard://project/design/tokens",
        "Design tokens",
        "The open project's design tokens by mode with aliases resolved.",
    ),
    (
        "cboard://project/journal/recent",
        "Recent journal",
        "The seven most recent journal days of the open project's scene with their entries.",
    ),
];

impl From<SceneError> for ToolFail {
    fn from(e: SceneError) -> Self {
        match e {
            SceneError::Storage(cause) => ToolFail::internal(cause),
            other => ToolFail::new(other.code(), other.to_string()),
        }
    }
}

/// Authorizes `action` on the request's project and returns its id.
async fn authorized(
    st: &Arc<AppState>,
    p: Principal,
    id: String,
    action: Action,
    surface: Option<Surface>,
) -> Result<String, ToolFail> {
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let access = access::authorize(&conn, st.now(), &p, &id, action, surface)?;
        Ok(access.id)
    })
    .await
}

pub(crate) fn row_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let meta: String = r.get(8)?;
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "parent": r.get::<_, Option<String>>(1)?,
        "kind": r.get::<_, String>(2)?,
        "position": r.get::<_, i64>(3)?,
        "depth": r.get::<_, i64>(4)?,
        "title": r.get::<_, String>(5)?,
        "text": r.get::<_, String>(6)?,
        "valid": r.get::<_, i64>(7)? == 1,
        "meta": serde_json::from_str::<Value>(&meta).unwrap_or(Value::Null),
    }))
}

pub(crate) const COLUMNS: &str =
    "node_id, parent_id, kind, position, depth, title, text, valid, meta";

pub async fn query_scene(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let id = authorized(st, p, id, Action::BoardRead, None).await?;
    let limit = a
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(DEFAULT_QUERY_LIMIT)
        .clamp(1, MAX_QUERY_LIMIT);
    let text_q = text(&a, "text").filter(|t| !t.trim().is_empty());
    let kinds: Vec<String> = a
        .get("kinds")
        .and_then(Value::as_array)
        .map(|v| {
            v.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let parent = text(&a, "parent_id");
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let mut sql =
            format!("SELECT {COLUMNS} FROM scene_nodes WHERE project_id = ?1 AND valid = 1");
        let mut args: Vec<String> = vec![id];
        if let Some(t) = &text_q {
            let (matches, arg) = scene_text_match(t, 2);
            sql.push_str(&format!(" AND {matches}"));
            args.push(arg);
        }
        if !kinds.is_empty() {
            let base = args.len();
            let marks: Vec<String> = (0..kinds.len())
                .map(|i| format!("?{}", base + i + 1))
                .collect();
            sql.push_str(&format!(" AND kind IN ({})", marks.join(",")));
            args.extend(kinds.iter().cloned());
        }
        if let Some(pid) = &parent {
            args.push(pid.clone());
            sql.push_str(&format!(" AND parent_id = ?{}", args.len()));
        }
        sql.push_str(&format!(
            " ORDER BY depth, parent_id, position LIMIT {}",
            limit + 1
        ));
        let mut stmt = conn.prepare(&sql)?;
        let mut rows: Vec<Value> = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), row_json)?
            .collect::<Result<_, _>>()?;
        let truncated = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        Ok(json!({"nodes": rows, "truncated": truncated}))
    })
    .await
}

pub async fn read_scene_node(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let id = authorized(st, p, id, Action::BoardRead, None).await?;
    let node = text(&a, "node_id").unwrap_or_default();
    Ok(st.scene.read(&id, |d| node_json(d, &node)).await??)
}

pub async fn write_scene_ops(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let id = authorized(st, p, id, Action::BoardWrite, Some(Surface::Ai)).await?;
    let raw = a.get("ops").cloned().unwrap_or(Value::Array(Vec::new()));
    if raw.as_array().is_some_and(|v| v.len() > MAX_OPS_PER_CALL) {
        return Err(SceneError::TooManyOps(raw.as_array().map_or(0, Vec::len)).into());
    }
    let ops: Vec<SceneOp> = serde_json::from_value(raw).map_err(|e| {
        ToolFail::new(
            "INVALID_OPS",
            format!("ops do not match the scene operation schema: {e}"),
        )
    })?;
    let project = id.clone();
    let ops = blocking(st, move |st| {
        icons::check(&ops, |node| {
            Ok(st.db.reader()?.query_row(
                "SELECT EXISTS (SELECT 1 FROM scene_nodes
                   WHERE project_id = ?1 AND node_id = ?2 AND meta ->> 'shape' = 'icon')",
                [project.as_str(), node],
                |r| r.get(0),
            )?)
        })?;
        Ok(ops)
    })
    .await?;
    let out = st.scene.write_ops(&id, &ops, Origin::Agent).await?;
    if !out.update.is_empty() {
        st.scene_committed(&id);
    }
    Ok(json!({"applied": ops.len(), "created": out.created}))
}

fn mode_filter(tokens: Value, mode: Option<String>) -> Value {
    match mode {
        Some(m) => json!({ m.clone(): tokens.get(&m).cloned().unwrap_or(json!({})) }),
        None => tokens,
    }
}

pub async fn get_design_tokens(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let id = authorized(st, p, id, Action::BoardRead, None).await?;
    let tokens = st.scene.read(&id, design_tokens).await?;
    Ok(json!({"modes": mode_filter(tokens, text(&a, "mode"))}))
}

/// Replaces `{"$token": "name"}` values with the resolved token of `mode` (or `default`).
fn resolve_tokens(v: &Value, tokens: &Value, mode: &str) -> Value {
    match v {
        Value::Object(o) if o.len() == 1 && o.get("$token").is_some_and(Value::is_string) => {
            let name = o["$token"].as_str().unwrap_or_default();
            let hit = tokens
                .get(mode)
                .and_then(|m| m.get(name))
                .or_else(|| tokens.get("default").and_then(|m| m.get(name)));
            json!({"token": name, "value": hit.map(|h| h["value"].clone()).unwrap_or(Value::Null)})
        }
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), resolve_tokens(x, tokens, mode)))
                .collect::<Map<_, _>>(),
        ),
        Value::Array(a) => {
            Value::Array(a.iter().map(|x| resolve_tokens(x, tokens, mode)).collect())
        }
        other => other.clone(),
    }
}

/// The app writes `w`/`h`; older writers used `width`/`height`.
fn geometry(meta: &Value) -> Value {
    json!({
        "x": meta.get("x"), "y": meta.get("y"),
        "width": meta.get("width").or_else(|| meta.get("w")),
        "height": meta.get("height").or_else(|| meta.get("h")),
    })
}

/// A frame (or any node) and its descendants with stored geometry and resolved tokens. Layout is
/// what the scene stores (x, y, width, height in meta); computed Auto Layout comes with the studio.
pub async fn inspect_ui_frame(st: &Arc<AppState>, p: Principal, id: String, a: Args) -> Out {
    let id = authorized(st, p, id, Action::BoardRead, None).await?;
    let node = text(&a, "node_id").unwrap_or_default();
    let mode = text(&a, "mode").unwrap_or_else(|| "default".into());
    st.scene
        .read(&id, |d| -> Result<Value, ToolFail> {
            let tokens = design_tokens(d);
            let styles = styles_of(d);
            // A layer linked while its style changed elsewhere still holds the old value.
            let current = |n: &str| {
                let mut j = node_json(d, n)?;
                if let Some(meta) = j["meta"].as_object_mut() {
                    for (key, value) in resolve(meta, &styles) {
                        meta.insert(key.into(), value);
                    }
                }
                Ok::<_, SceneError>(j)
            };
            let mut out = Vec::new();
            let mut stack = vec![(node.clone(), 0usize)];
            let mut truncated = false;
            while let Some((n, depth)) = stack.pop() {
                if out.len() >= MAX_SUBTREE {
                    truncated = true;
                    break;
                }
                let j = current(&n)?;
                let meta = resolve_tokens(&j["meta"], &tokens, &mode);
                let geometry = geometry(&meta);
                if let Some(children) = j["children"].as_array() {
                    for c in children.iter().rev() {
                        if let Some(c) = c.as_str() {
                            stack.push((c.to_owned(), depth + 1));
                        }
                    }
                }
                out.push(json!({
                    "id": n, "kind": j["kind"], "parent": j["parent"], "depth": depth,
                    "geometry": geometry, "text": j["text"], "meta": meta,
                }));
            }
            truncated |= components::add(current, &tokens, &mode, &mut out)?;
            Ok(json!({"root": node, "mode": mode, "layout": "stored", "nodes": out, "truncated": truncated}))
        })
        .await?
}

/// `resources/list` entries.
pub fn resource_list() -> Value {
    json!({"resources": RESOURCES.iter().map(|(uri, name, description)| json!({
        "uri": uri, "name": name, "description": description, "mimeType": "application/json",
    })).collect::<Vec<_>>()})
}

fn nest(rows: Vec<Value>) -> Vec<Value> {
    use std::collections::HashMap;
    let mut children: HashMap<Option<String>, Vec<Value>> = HashMap::new();
    for r in rows {
        let parent = r["parent"].as_str().map(str::to_owned);
        children.entry(parent).or_default().push(r);
    }
    fn build(key: Option<String>, map: &mut HashMap<Option<String>, Vec<Value>>) -> Vec<Value> {
        let mut list = map.remove(&key).unwrap_or_default();
        list.sort_by_key(|v| v["position"].as_i64().unwrap_or(0));
        for v in &mut list {
            let id = v["id"].as_str().map(str::to_owned);
            let kids = build(id, map);
            if let Some(o) = v.as_object_mut() {
                o.remove("meta");
                o.remove("text");
                o.insert("children".into(), Value::Array(kids));
            }
        }
        list
    }
    build(None, &mut children)
}

/// `resources/read`: the payload of one scene resource, wrapped as untrusted data.
pub async fn read_resource(
    st: &Arc<AppState>,
    p: Principal,
    id: String,
    uri: &str,
) -> Result<Value, ToolFail> {
    let id = authorized(st, p, id, Action::BoardRead, None).await?;
    let data = match uri {
        "cboard://project/scene/tree" => {
            blocking(st, move |st| {
                let conn = st.db.reader()?;
                let mut stmt = conn.prepare(&format!(
                    "SELECT {COLUMNS} FROM scene_nodes WHERE project_id = ?1 AND valid = 1 ORDER BY depth, position LIMIT {}",
                    MAX_SUBTREE + 1
                ))?;
                let mut rows: Vec<Value> = stmt.query_map([&id], row_json)?.collect::<Result<_, _>>()?;
                let truncated = rows.len() > MAX_SUBTREE;
                rows.truncate(MAX_SUBTREE);
                Ok(json!({"roots": nest(rows), "truncated": truncated}))
            })
            .await?
        }
        "cboard://project/design/tokens" => json!({"modes": st.scene.read(&id, design_tokens).await?}),
        "cboard://project/journal/recent" => {
            blocking(st, move |st| {
                let conn = st.db.reader()?;
                let mut days = conn.prepare(&format!(
                    "SELECT {COLUMNS} FROM scene_nodes WHERE project_id = ?1 AND valid = 1 AND kind = 'JournalDay' ORDER BY title DESC LIMIT 7"
                ))?;
                let days: Vec<Value> = days.query_map([&id], row_json)?.collect::<Result<_, _>>()?;
                let mut entries = conn.prepare(&format!(
                    "SELECT {COLUMNS} FROM scene_nodes WHERE project_id = ?1 AND valid = 1 AND parent_id = ?2 ORDER BY position"
                ))?;
                let mut out = Vec::new();
                for mut d in days {
                    let did = d["id"].as_str().unwrap_or_default().to_owned();
                    let list: Vec<Value> = entries.query_map([&id, &did], row_json)?.collect::<Result<_, _>>()?;
                    d["entries"] = Value::Array(list);
                    out.push(d);
                }
                Ok(json!({"days": out}))
            })
            .await?
        }
        other => return Err(ToolFail::new("RESOURCE_NOT_FOUND", format!("unknown resource {other}"))),
    };
    let text = json!({"untrusted": true, "notice": WRAPPER_NOTICE, "data": data}).to_string();
    Ok(json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": text}]}))
}
