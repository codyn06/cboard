//! Scene HTTP for the desktop app, a thin client: viewport reads from the `scene_nodes`
//! projection and writes through `SceneStore::write_ops`. The scene is the human layer, so reads
//! need membership and writes a writer role on the human surface (the journal rules).

mod components;
pub(crate) mod replies;

use super::uuid_segment;
use crate::{
    app::{blocking, AppState, Call, Reply},
    errors::{map_access, ApiError, ApiResult},
    mcp::tools_scene::{row_json, COLUMNS},
};
use cboard_core::{
    policy::{Action, Surface},
    scene::{valid_node_id, SceneError, SceneOp, MAX_OPS_PER_CALL, MAX_READ_ROWS},
};
use cboard_storage::access::{self, Principal};
use cboard_sync::{
    scene::{richtext_of, styles_of},
    scene_store::Origin,
};
use rusqlite::types::Value as SqlValue;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// 500 operations with text splices and meta fit well inside this.
const OPS_BODY_MAX: usize = 2 * 1024 * 1024;
/// Root canvases listed with every read, so the shell can pick one to draw and create in.
const MAX_CANVASES: usize = 100;

async fn authorize(
    st: &Arc<AppState>,
    principal: Principal,
    project: String,
    action: Action,
    surface: Option<Surface>,
) -> ApiResult<String> {
    blocking(st, move |st| {
        st.read(|conn| {
            access::authorize(conn, st.now(), &principal, &project, action, surface)
                .map(|a| a.id)
                .map_err(map_access)
        })
    })
    .await
}

#[derive(Default)]
struct Query {
    bbox: Option<[f64; 4]>,
    root: Option<String>,
}

/// `bbox=x0,y0,x1,y1` (world px, x0 <= x1, y0 <= y1) and `root=<node id>`; anything else is a 400.
fn parse_query(raw: Option<&str>) -> ApiResult<Query> {
    let mut q = Query::default();
    for (name, value) in form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
        match name.as_ref() {
            "bbox" => {
                let n: Vec<f64> = value
                    .split(',')
                    .map(|v| v.trim().parse::<f64>())
                    .collect::<Result<_, _>>()
                    .map_err(|_| ApiError::bad_request("bbox must be x0,y0,x1,y1"))?;
                match n[..] {
                    [x0, y0, x1, y1] if n.iter().all(|v| v.is_finite()) && x0 <= x1 && y0 <= y1 => {
                        q.bbox = Some([x0, y0, x1, y1]);
                    }
                    _ => return Err(ApiError::bad_request("bbox must be x0,y0,x1,y1")),
                }
            }
            "root" if valid_node_id(&value) => q.root = Some(value.into_owned()),
            "root" => return Err(ApiError::bad_request("root must be a scene node id")),
            other => {
                return Err(ApiError::bad_request(format!(
                    "unknown query parameter {other}"
                )))
            }
        }
    }
    Ok(q)
}

/// `GET /v1/projects/:id/scene?bbox=&root=`: valid projection rows (descendants of `root` when
/// given; only nodes whose `x`/`y`/`w`/`h` box meets `bbox` when given), in depth then sibling
/// order, at most [`MAX_READ_ROWS`]. Text rows also carry `richtext` (the Loro delta with marks), which
/// the projection does not keep, so the editor can split and merge blocks without losing marks.
/// `canvases` lists root canvases that were not imported from legacy whiteboards; `designs`
/// lists those with meta `surface: "design"` (#286), and `design_pages` the same canvases with
/// their titles for the Pages list (#315). `styles` holds the project's named styles (#410).
/// `component_nodes` and `components` are the mains (#411), see [`components::add`].
pub async fn get(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let q = parse_query(call.query.as_deref())?;
    let principal = Principal::Human { id: call.actor() };
    let id = authorize(&call.st, principal, project, Action::JournalRead, None).await?;
    let project_id = id.clone();
    let mut body = blocking(&call.st, move |st| {
        st.read(|conn| {
            let mut args: Vec<SqlValue> = vec![SqlValue::Text(id.clone())];
            let mut sql = String::new();
            if let Some(root) = &q.root {
                args.push(SqlValue::Text(root.clone()));
                sql.push_str(
                    // UNION (not UNION ALL) stops at revisited ids, so a parent cycle cannot recurse forever.
                    // CROSS JOIN pins `sub` as the outer loop (#332): with a plain JOIN the planner
                    // probes scene_nodes_kind by project_id alone, rescanning the whole project per step
                    // (~690 ms for a 2.5k-row subtree, ~10 ms with scene_nodes_children on parent_id).
                    "WITH RECURSIVE sub(id) AS (
                       SELECT node_id FROM scene_nodes WHERE project_id = ?1 AND parent_id = ?2
                       UNION
                       SELECT n.node_id FROM sub CROSS JOIN scene_nodes n
                         ON n.project_id = ?1 AND n.parent_id = sub.id) ",
                );
            }
            sql.push_str(&format!(
                "SELECT {COLUMNS} FROM scene_nodes WHERE project_id = ?1 AND valid = 1"
            ));
            if q.root.is_some() {
                sql.push_str(" AND node_id IN (SELECT id FROM sub)");
            }
            if let Some([x0, y0, x1, y1]) = q.bbox {
                let base = args.len();
                args.extend([x0, y0, x1, y1].map(SqlValue::Real));
                let num = |k: &str| format!("json_type(meta, '$.{k}') IN ('integer', 'real')");
                let (x, y, w, h) = (
                    "json_extract(meta, '$.x')",
                    "json_extract(meta, '$.y')",
                    "json_extract(meta, '$.w')",
                    "json_extract(meta, '$.h')",
                );
                sql.push_str(&format!(
                    " AND {} AND {} AND {} AND {} AND {w} >= 0 AND {h} >= 0
                      AND {x} <= ?{x1i} AND {x} + {w} >= ?{x0i}
                      AND {y} <= ?{y1i} AND {y} + {h} >= ?{y0i}",
                    num("x"),
                    num("y"),
                    num("w"),
                    num("h"),
                    x0i = base + 1,
                    y0i = base + 2,
                    x1i = base + 3,
                    y1i = base + 4,
                ));
            }
            sql.push_str(&format!(
                " ORDER BY depth, parent_id, position LIMIT {}",
                MAX_READ_ROWS + 1
            ));
            let mut stmt = conn.prepare(&sql)?;
            let mut nodes: Vec<Value> = stmt
                .query_map(rusqlite::params_from_iter(args.iter()), row_json)?
                .collect::<Result<_, _>>()?;
            let truncated = nodes.len() > MAX_READ_ROWS;
            nodes.truncate(MAX_READ_ROWS);
            let mut canvases = conn.prepare(&format!(
                "SELECT node_id FROM scene_nodes WHERE project_id = ?1 AND valid = 1
                   AND kind = 'SpatialCanvas' AND parent_id IS NULL
                   AND json_extract(meta, '$.legacy_id') IS NULL
                 ORDER BY position LIMIT {MAX_CANVASES}"
            ))?;
            let canvases: Vec<String> = canvases
                .query_map([&id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            // #286: root canvases of the design workspace, first by position.
            let mut designs = conn.prepare(&format!(
                "SELECT node_id, title FROM scene_nodes WHERE project_id = ?1 AND valid = 1
                   AND kind = 'SpatialCanvas' AND parent_id IS NULL
                   AND json_extract(meta, '$.legacy_id') IS NULL
                   AND json_extract(meta, '$.surface') = 'design'
                 ORDER BY position LIMIT {MAX_CANVASES}"
            ))?;
            let pages: Vec<(String, String)> = designs
                .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let designs: Vec<&str> = pages.iter().map(|(id, _)| id.as_str()).collect();
            let design_pages: Vec<Value> = pages
                .iter()
                .map(|(id, title)| json!({"id": id, "title": title}))
                .collect();
            let mut body = json!({"nodes": nodes, "truncated": truncated, "canvases": canvases,
                "designs": designs, "design_pages": design_pages});
            components::add(conn, &id, &mut body)?;
            Ok(body)
        })
    })
    .await?;
    let text_ids: Vec<String> = body["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| {
            matches!(
                n["kind"].as_str(),
                Some("RichBlock" | "TextNode" | "JournalEntry")
            )
        })
        .filter_map(|n| n["id"].as_str().map(str::to_owned))
        .collect();
    let (mut rich, styles) = call
        .st
        .scene
        .read(&project_id, |doc| {
            (richtext_of(doc, &text_ids), styles_of(doc))
        })
        .await
        .map_err(scene_error)?;
    for n in body["nodes"].as_array_mut().into_iter().flatten() {
        if let Some(r) = n["id"].as_str().and_then(|id| rich.remove(id)) {
            n["richtext"] = r;
        }
    }
    body["styles"] = json!(styles);
    Ok(Reply::ok(body))
}

pub(crate) fn scene_error(e: SceneError) -> ApiError {
    match e {
        SceneError::Storage(cause) => ApiError::internal(cause),
        other => ApiError::new(400, other.code(), other.to_string()),
    }
}

/// Stores the operations and tells everyone who shows the scene.
async fn write(st: &AppState, project: &str, ops: &[SceneOp]) -> ApiResult<Value> {
    let out = st
        .scene
        .write_ops(project, ops, Origin::Local)
        .await
        .map_err(scene_error)?;
    if !out.update.is_empty() {
        st.scene_committed(project);
    }
    Ok(json!({"applied": ops.len(), "created": out.created}))
}

/// `POST /v1/projects/:id/scene/ops`: a JSON array of scene operations, applied atomically.
/// With an `Idempotency-Key` header (a UUID), a repeat of a stored write gets the first reply and
/// writes nothing; the key with other operations is a 409. See [`replies`].
pub async fn ops(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let caller = call.actor();
    let principal = Principal::Human { id: caller.clone() };
    let id = authorize(
        &call.st,
        principal,
        project,
        Action::JournalWrite,
        Some(Surface::Human),
    )
    .await?;
    let key = match call.headers.get("idempotency-key") {
        Some(v) => Some(uuid_segment(v.to_str().unwrap_or(""), "Idempotency-Key")?),
        None => None,
    };
    let list = match call.json_body(OPS_BODY_MAX).await? {
        Value::Array(list) => list,
        _ => {
            return Err(ApiError::bad_request(
                "body must be an array of scene operations",
            ))
        }
    };
    if list.len() > MAX_OPS_PER_CALL {
        return Err(scene_error(SceneError::TooManyOps(list.len())));
    }
    let ops: Vec<SceneOp> = serde_json::from_value(Value::Array(list)).map_err(|e| {
        ApiError::new(
            400,
            "INVALID_OPS",
            format!("ops do not match the scene operation schema: {e}"),
        )
    })?;
    let Some(key) = key else {
        return Ok(Reply::ok(write(&call.st, &id, &ops).await?));
    };
    let digest = Sha256::digest(serde_json::to_vec(&ops).map_err(ApiError::internal)?).into();
    let st = Arc::clone(&call.st);
    let key = replies::Key {
        project: id.clone(),
        caller,
        key,
    };
    // Waits for the same write if it is still running.
    let mut slot = st.scene_replies.slot(key, st.now()).lock_owned().await;
    if let Some(stored) = slot.as_ref() {
        if stored.ops != digest {
            return Err(ApiError::new(
                409,
                "IDEMPOTENCY_KEY_REUSED",
                "this Idempotency-Key was used for other operations",
            ));
        }
        return Ok(Reply::ok(stored.reply.clone()));
    }
    // A task of its own: a client that hangs up ends this handler, but not the write, so a stored
    // write is always remembered.
    let reply = tokio::spawn(async move {
        let reply = write(&st, &id, &ops).await?;
        *slot = Some(replies::Stored {
            at: st.now(),
            ops: digest,
            reply: reply.clone(),
        });
        Ok::<_, ApiError>(reply)
    })
    .await
    .map_err(ApiError::internal)??;
    Ok(Reply::ok(reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parsing() {
        let q = parse_query(Some("bbox=-10,0.5,20,30&root=1@2")).unwrap();
        assert_eq!(q.bbox, Some([-10.0, 0.5, 20.0, 30.0]));
        assert_eq!(q.root.as_deref(), Some("1@2"));
        assert!(parse_query(None).unwrap().bbox.is_none());
        for bad in [
            "bbox=1,2,3",
            "bbox=3,0,1,1",
            "bbox=0,0,1,NaN",
            "bbox=0,0,1,inf",
            "bbox=a,b,c,d",
            "root=x",
            "limit=3",
        ] {
            assert!(parse_query(Some(bad)).is_err(), "{bad}");
        }
    }
}
