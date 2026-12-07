//! Board tools (ticket 4b): list_boards, read_human_board, read_ai_board, render_board_snapshot,
//! create_ai_board and apply_ai_board_ops. Reads and writes go through the storage crate's agent
//! board functions; this module decides who may (board.read / board.write, the surface of the
//! board) and shapes the results as packages/board-sync/src/agent.ts does.

use super::{
    budget::cut_text,
    tools_graph::{active_project, blocking, int, text, uuid, Args, Out},
    ToolFail,
};
use crate::{app::AppState, ws::notify_board_changed};
use cboard_core::{
    policy::{Action, Surface},
    text::js_trim,
};
use cboard_storage::{
    access::{self, AccessError, Principal},
    agent_boards,
};
use serde_json::{json, Map, Value};
use std::{cmp::Ordering, sync::Arc};

/// Characters of a text element the digest carries.
const DIGEST_TEXT: usize = 2000;

fn not_found() -> AccessError {
    AccessError::new(404, "not_found")
}

pub async fn list_boards(st: &Arc<AppState>, p: Principal, a: Args) -> Out {
    let (id, cursor) = (active_project(st)?, uuid(&a, "cursor"));
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let access = access::authorize(&conn, st.now(), &p, &id, Action::BoardRead, None)?;
        Ok(agent_boards::list_boards(
            &conn,
            &access.id,
            cursor.as_deref(),
        )?)
    })
    .await
}

/// `Number(v ?? 0)` for a digest sort key.
fn number(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::String(s) if js_trim(s).is_empty() => 0.0,
        Value::String(s) => js_trim(s).parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// Top-to-bottom, left-to-right reading order of the live elements, with the fields a model needs
/// to follow the layout (an absent field stays absent, a null one stays null).
fn digest(elements: &[Value]) -> Vec<Value> {
    let mut live: Vec<&Value> = elements.iter().filter(|e| e["isDeleted"] != true).collect();
    let order = |a: &&Value, b: &&Value| {
        let dy = number(&a["y"]) - number(&b["y"]);
        let d = if dy != 0.0 && !dy.is_nan() {
            dy
        } else {
            number(&a["x"]) - number(&b["x"])
        };
        d.partial_cmp(&0.0).unwrap_or(Ordering::Equal)
    };
    live.sort_by(order);
    live.into_iter()
        .map(|e| {
            let mut m = Map::new();
            for key in [
                "id",
                "type",
                "text",
                "x",
                "y",
                "width",
                "height",
                "frameId",
                "containerId",
                "boundElements",
                "startBinding",
                "endBinding",
            ] {
                match (key, e.get(key)) {
                    ("text", Some(Value::String(s))) => {
                        m.insert(key.into(), cut_text(s, DIGEST_TEXT).into());
                    }
                    ("text", _) => {}
                    (_, Some(v)) => {
                        m.insert(key.into(), v.clone());
                    }
                    _ => {}
                }
            }
            Value::Object(m)
        })
        .collect()
}

pub async fn read_board(st: &Arc<AppState>, p: Principal, a: Args, surface: Surface) -> Out {
    let (id, board_id) = (
        active_project(st)?,
        text(&a, "board_id").unwrap_or_default(),
    );
    let (cursor, element_id) = (text(&a, "cursor"), text(&a, "element_id"));
    let limit = int(&a, "limit").unwrap_or(100);
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let access = access::authorize(&conn, st.now(), &p, &id, Action::BoardRead, None)?;
        let board = agent_boards::board(&conn, &access.id, &board_id)?.ok_or_else(not_found)?;
        if board.surface != surface {
            return Err(AccessError::new(400, "WRONG_SURFACE").into());
        }
        let (elements, truncated) = agent_boards::read_page(
            &conn,
            &board.id,
            cursor.as_deref(),
            limit,
            element_id.as_deref(),
        )?;
        let next = if truncated {
            elements.last().map_or(Value::Null, |e| e["id"].clone())
        } else {
            Value::Null
        };
        Ok(json!({
            "board": board.to_json(),
            "digest": {
                "untrusted": true,
                "reading_order": "top-to-bottom, left-to-right within this page",
                "elements": digest(&elements),
            },
            "elements": elements,
            "untrusted": true,
            "truncated": truncated,
            "next_cursor": next,
        }))
    })
    .await
}

/// Authorises and reads the scene, then answers that no renderer is built in (the browser draws
/// boards; read_*_board has the scene and its digest).
pub async fn render_board_snapshot(st: &Arc<AppState>, p: Principal, a: Args) -> Out {
    let (id, board_id) = (
        active_project(st)?,
        text(&a, "board_id").unwrap_or_default(),
    );
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        let access = access::authorize(&conn, st.now(), &p, &id, Action::BoardRead, None)?;
        let board = agent_boards::board(&conn, &access.id, &board_id)?.ok_or_else(not_found)?;
        agent_boards::check_snapshot_budget(&conn, &board.id)?;
        Err(ToolFail::new(
            "SNAPSHOT_UNAVAILABLE",
            "Snapshots are not enabled here.",
        ))
    })
    .await
}

pub async fn create_ai_board(st: &Arc<AppState>, p: Principal, a: Args) -> Out {
    let id = active_project(st)?;
    // zod trims the name before it checks its length.
    let name = js_trim(&text(&a, "name").unwrap_or_default()).to_owned();
    if name.is_empty() {
        return Err(ToolFail::input(
            "create_ai_board",
            "name: Too small: expected string to have >=1 characters",
        ));
    }
    let sources: Vec<String> = a
        .get("source_board_ids")
        .and_then(Value::as_array)
        .map(|v| {
            v.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let new_id = st.ids.new_id().to_string();
    let notify_pid = id.clone();
    let out = blocking(st, move |st| {
        st.db.write(|conn| {
            let now = st.now();
            let access =
                access::authorize(conn, now, &p, &id, Action::BoardWrite, Some(Surface::Ai))?;
            let Some(agent_id) = p.agent_id().map(str::to_owned) else {
                return Err(AccessError::new(403, "forbidden").into());
            };
            let board = agent_boards::create_ai_board(
                conn, now, &new_id, &access.id, &name, &sources, &agent_id,
            )?;
            Ok::<_, ToolFail>(board.to_json())
        })
    })
    .await?;
    st.sync.notify_local_change(&notify_pid);
    Ok(out)
}

pub async fn apply_ai_board_ops(st: &Arc<AppState>, p: Principal, a: Args) -> Out {
    let id = active_project(st)?.to_ascii_lowercase();
    let notify_pid = id.clone();
    let board_id = text(&a, "board_id").unwrap_or_default();
    let ops = agent_boards::parse_ops(a.get("ops").unwrap_or(&Value::Null))?;
    let mapped = agent_boards::prepare_ops(&ops, &*st.ids)?;
    let key = board_id.clone();
    let result = blocking(st, move |st| {
        st.db.write(|conn| {
            let now = st.now();
            let board = agent_boards::board(conn, &id, &key)?.ok_or_else(not_found)?;
            access::authorize(conn, now, &p, &id, Action::BoardWrite, Some(board.surface))?;
            let Some(agent_id) = p.agent_id().map(str::to_owned) else {
                return Err(AccessError::new(403, "HUMAN_BOARD_READ_ONLY").into());
            };
            if board.surface != Surface::Ai {
                return Err(AccessError::new(403, "HUMAN_BOARD_READ_ONLY").into());
            }
            Ok::<_, ToolFail>(agent_boards::apply_ops(
                conn, now, &board, &agent_id, &ops, &mapped, &*st.ids,
            )?)
        })
    })
    .await?;
    if result["accepted"].as_array().is_some_and(|l| !l.is_empty()) {
        notify_board_changed(st, &board_id).await;
        st.sync.notify_local_change(&notify_pid);
    }
    Ok(result)
}
