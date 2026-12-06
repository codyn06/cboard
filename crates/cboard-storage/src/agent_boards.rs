//! Boards as an agent sees them (packages/board-sync agent.ts AgentBoardService): the board
//! list, an AI board's creation, a page of its scene with creator/editor provenance, and the ops
//! batch of `apply_ai_board_ops`. Authorisation is the caller's (the MCP tools); the SQL, the
//! per-op version rules and the validation of the stored element live here. Run the write
//! functions inside one writer transaction (`Db::write`).

use crate::{
    access::AccessError,
    boards::{board_seq, element_error_reason, write_agent_element},
    DbError,
};
use cboard_core::{
    agent_element::{base_defaults, complete, references, rendered, validate_raw},
    board::WireElement,
    frac_index::key_between,
    policy::Surface,
    seams::IdGen,
    time::Timestamp,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// A page of `list_boards`.
const BOARD_PAGE: i64 = 100;
/// Bytes of elements one `read_*_board` page may carry.
const PAGE_BYTES: usize = 384 * 1024;
/// Bytes of "current" copies one apply result may inline.
const CURRENT_BYTES: usize = 256 * 1024;
const ELEMENT_BYTES: usize = 250_000;
const OPS_BYTES: usize = 1024 * 1024;
const SNAPSHOT_MAX_ELEMENTS: i64 = 5000;
const SNAPSHOT_MAX_SCENE_BYTES: i64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    pub id: String,
    pub project_id: String,
    pub surface: Surface,
    pub name: String,
    pub source_board_ids: Option<Vec<String>>,
}

impl Board {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "project_id": self.project_id,
            "surface": self.surface.as_str(),
            "name": self.name,
            "source_board_ids": self.source_board_ids,
        })
    }
}

fn not_found() -> AccessError {
    AccessError::new(404, "not_found")
}

fn board_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Board> {
    let sources: Option<String> = r.get(4)?;
    let surface: String = r.get(2)?;
    Ok(Board {
        id: r.get(0)?,
        project_id: r.get(1)?,
        surface: if surface == "ai" {
            Surface::Ai
        } else {
            Surface::Human
        },
        name: r.get(3)?,
        source_board_ids: sources.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()),
    })
}

const BOARD_COLUMNS: &str = "id, project_id, surface, name, source_board_ids";

/// An active board of the project (`board()`); any text that is not a UUID is not found.
pub fn board(
    conn: &Connection,
    project_id: &str,
    board_id: &str,
) -> Result<Option<Board>, DbError> {
    if !crate::boards::is_uuid(board_id) {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            &format!(
                "SELECT {BOARD_COLUMNS} FROM whiteboards WHERE id=?1 AND project_id=?2 AND NOT archived"
            ),
            (board_id.to_ascii_lowercase(), project_id),
            board_row,
        )
        .optional()?)
}

/// `{boards, truncated, next_cursor}`: active boards by id, 100 per page.
pub fn list_boards(
    conn: &Connection,
    project_id: &str,
    cursor: Option<&str>,
) -> Result<Value, AccessError> {
    if cursor.is_some_and(|c| !crate::boards::is_uuid(c)) {
        return Err(AccessError::new(400, "INVALID_CURSOR"));
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT {BOARD_COLUMNS} FROM whiteboards
          WHERE project_id=?1 AND NOT archived AND (?2 IS NULL OR id > ?2) ORDER BY id LIMIT ?3"
    ))?;
    let mut rows = stmt
        .query_map(
            (
                project_id,
                cursor.map(str::to_ascii_lowercase),
                BOARD_PAGE + 1,
            ),
            board_row,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let more = rows.len() as i64 > BOARD_PAGE;
    rows.truncate(BOARD_PAGE as usize);
    let next = if more {
        rows.last().map_or(Value::Null, |b| json!(b.id))
    } else {
        Value::Null
    };
    Ok(json!({
        "boards": rows.iter().map(Board::to_json).collect::<Vec<_>>(),
        "truncated": more,
        "next_cursor": next,
    }))
}

/// Creates an AI board whose sources must be active human boards of the project.
pub fn create_ai_board(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    project_id: &str,
    name: &str,
    sources: &[String],
    agent_id: &str,
) -> Result<Board, AccessError> {
    let mut unique: Vec<String> = Vec::new();
    for s in sources {
        let s = s.to_ascii_lowercase();
        if !unique.contains(&s) {
            unique.push(s);
        }
    }
    for s in &unique {
        let b = board(conn, project_id, s)?.ok_or_else(not_found)?;
        if b.surface != Surface::Human {
            return Err(AccessError::new(400, "INVALID_SOURCE_BOARD"));
        }
    }
    conn.execute(
        "INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind, source_board_ids, created_at)
         VALUES (?1, ?2, 'ai', ?3, ?4, 'agent', ?5, ?6)",
        (id, project_id, name, agent_id, json!(unique).to_string(), now.to_string()),
    )?;
    Ok(Board {
        id: id.to_owned(),
        project_id: project_id.to_owned(),
        surface: Surface::Ai,
        name: name.to_owned(),
        source_board_ids: Some(unique),
    })
}

#[derive(Debug, Clone)]
struct Row {
    element_id: String,
    version: i64,
    index: Option<String>,
    is_deleted: bool,
    data: Map<String, Value>,
    author_kind: String,
    author_id: String,
    last_editor_kind: String,
    last_editor_id: String,
    version_nonce: i64,
}

const ROW_COLUMNS: &str = r#"element_id, version, version_nonce, "index", is_deleted, data, author_kind, author_id, last_editor_kind, last_editor_id"#;

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let data: String = r.get(5)?;
    Ok(Row {
        element_id: r.get(0)?,
        version: r.get(1)?,
        version_nonce: r.get(2)?,
        index: r.get(3)?,
        is_deleted: r.get(4)?,
        data: match serde_json::from_str(&data) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        },
        author_kind: r.get(6)?,
        author_id: r.get(7)?,
        last_editor_kind: r.get(8)?,
        last_editor_id: r.get(9)?,
    })
}

/// The element as an agent reads it: the scene fields plus who made and last edited it.
fn element(r: &Row) -> Value {
    let mut m = r.data.clone();
    m.insert("id".into(), json!(r.element_id));
    m.insert("version".into(), json!(r.version));
    m.insert("versionNonce".into(), json!(r.version_nonce));
    m.insert("index".into(), json!(r.index));
    m.insert("isDeleted".into(), json!(r.is_deleted));
    m.insert("author_kind".into(), json!(r.author_kind));
    m.insert("author_id".into(), json!(r.author_id));
    m.insert("last_editor_kind".into(), json!(r.last_editor_kind));
    m.insert("last_editor_id".into(), json!(r.last_editor_id));
    Value::Object(m)
}

/// One page of a board's elements in element-id order: (elements, truncated). A page ends early
/// at 384 KiB (always keeping its first element).
pub fn read_page(
    conn: &Connection,
    board_id: &str,
    cursor: Option<&str>,
    limit: i64,
    element_id: Option<&str>,
) -> Result<(Vec<Value>, bool), DbError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ROW_COLUMNS} FROM whiteboard_elements
          WHERE board_id=?1 AND (?2 IS NULL OR element_id > ?2) AND (?4 IS NULL OR element_id = ?4)
          ORDER BY element_id LIMIT ?3"
    ))?;
    let rows = stmt
        .query_map((board_id, cursor, limit + 1, element_id), row)?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out: Vec<Value> = Vec::new();
    let mut bytes = 0;
    for r in rows.iter().take(limit as usize) {
        let e = element(r);
        let size = e.to_string().len();
        if !out.is_empty() && bytes + size > PAGE_BYTES {
            break;
        }
        bytes += size;
        out.push(e);
    }
    let truncated = rows.len() > out.len();
    Ok((out, truncated))
}

/// The checks `snapshotScene` makes before drawing: a whole-board render refuses a board past its
/// element or byte budget (BOARD_TOO_LARGE, 413).
pub fn check_snapshot_budget(conn: &Connection, board_id: &str) -> Result<(), AccessError> {
    let (count, bytes): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(length(CAST(data AS BLOB))), 0) FROM whiteboard_elements
          WHERE board_id=?1 AND NOT is_deleted",
        [board_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if count > SNAPSHOT_MAX_ELEMENTS || bytes > SNAPSHOT_MAX_SCENE_BYTES {
        return Err(AccessError::with_message(
            413,
            "BOARD_TOO_LARGE",
            "BOARD_TOO_LARGE",
        ));
    }
    Ok(())
}

/// One operation of `apply_ai_board_ops` after the schema check.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Create {
        client_id: Option<String>,
        element: Map<String, Value>,
    },
    Update {
        element_id: String,
        base_version: i64,
        element: Map<String, Value>,
    },
    Delete {
        element_id: String,
        base_version: i64,
    },
}

fn bad(code: &'static str) -> AccessError {
    AccessError::new(400, code)
}

/// Parses the (schema-checked) ops array. `SIZE_LIMIT` first, as agent.ts does.
pub fn parse_ops(input: &Value) -> Result<Vec<Op>, AccessError> {
    if input.to_string().len() > OPS_BYTES {
        return Err(AccessError::new(413, "SIZE_LIMIT"));
    }
    let list = input.as_array().ok_or_else(|| bad("INVALID_ARGUMENTS"))?;
    list.iter()
        .map(|o| {
            let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_owned);
            let element = || o.get("element").and_then(Value::as_object).cloned();
            let version = || o.get("base_version").and_then(Value::as_i64);
            match o.get("op").and_then(Value::as_str) {
                Some("create") => Ok(Op::Create {
                    client_id: text("client_id"),
                    element: element().ok_or_else(|| bad("INVALID_ARGUMENTS"))?,
                }),
                Some("update") => Ok(Op::Update {
                    element_id: text("element_id").ok_or_else(|| bad("INVALID_ARGUMENTS"))?,
                    base_version: version().ok_or_else(|| bad("INVALID_ARGUMENTS"))?,
                    element: element().ok_or_else(|| bad("INVALID_ARGUMENTS"))?,
                }),
                Some("delete") => Ok(Op::Delete {
                    element_id: text("element_id").ok_or_else(|| bad("INVALID_ARGUMENTS"))?,
                    base_version: version().ok_or_else(|| bad("INVALID_ARGUMENTS"))?,
                }),
                _ => Err(bad("INVALID_ARGUMENTS")),
            }
        })
        .collect()
}

/// Whitelist checks before anything is read or written, in op order: SERVER_METADATA and
/// INVALID_ELEMENT for a raw element, DUPLICATE_CLIENT_ID for a repeated client id. Returns the
/// ids the batch's client ids stand for.
pub fn prepare_ops(ops: &[Op], ids: &dyn IdGen) -> Result<HashMap<String, String>, AccessError> {
    let mut mapped = HashMap::new();
    for op in ops {
        match op {
            Op::Create { client_id, element } => {
                validate_raw(element).map_err(|e| bad(e.code()))?;
                if let Some(c) = client_id {
                    if mapped.contains_key(c) {
                        return Err(bad("DUPLICATE_CLIENT_ID"));
                    }
                    mapped.insert(c.clone(), ids.new_id().to_string());
                }
            }
            Op::Update { element, .. } => validate_raw(element).map_err(|e| bad(e.code()))?,
            Op::Delete { .. } => {}
        }
    }
    Ok(mapped)
}

fn rand_int() -> i64 {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).expect("system randomness");
    1 + i64::from(u32::from_le_bytes(b) % 2_147_483_646)
}

/// Rejections of one batch; a "current" copy is inlined once per element and within 256 KiB.
struct Rejected {
    list: Vec<Value>,
    bytes: usize,
    included: HashSet<String>,
}

impl Rejected {
    fn push(
        &mut self,
        project: &str,
        board: &str,
        op_index: usize,
        id: &str,
        reason: &str,
        row: Option<&Row>,
    ) {
        let current = row.map(element);
        let size = current.as_ref().map_or(0, |c| c.to_string().len());
        if current.is_some() && (self.included.contains(id) || self.bytes + size > CURRENT_BYTES) {
            self.list.push(json!({
                "op_index": op_index, "id": id, "reason": reason, "current": null,
                "current_omitted": true,
                "read_current": {"tool": "read_ai_board", "project_id": project, "board_id": board, "element_id": id},
            }));
        } else {
            self.bytes += size;
            if current.is_some() {
                self.included.insert(id.to_owned());
            }
            self.list.push(json!({
                "op_index": op_index, "id": id, "reason": reason,
                "current": current.unwrap_or(Value::Null),
            }));
        }
    }
}

/// Applies a batch to an AI board as `agent_id`. The caller has authorised the write and checked
/// that the board is an AI board; `mapped` is the result of [`prepare_ops`]. Returns
/// `{accepted, rejected, seq}`.
pub fn apply_ops(
    conn: &Connection,
    now: Timestamp,
    board: &Board,
    agent_id: &str,
    ops: &[Op],
    mapped: &HashMap<String, String>,
    ids: &dyn IdGen,
) -> Result<Value, AccessError> {
    let mut last_index: Option<String> = conn
        .query_row(
            r#"SELECT "index" FROM whiteboard_elements WHERE board_id=?1 AND "index" IS NOT NULL
              ORDER BY "index" DESC LIMIT 1"#,
            [&board.id],
            |r| r.get(0),
        )
        .optional()?;
    let mut accepted: Vec<Value> = Vec::new();
    let mut rejected = Rejected {
        list: Vec::new(),
        bytes: 0,
        included: HashSet::new(),
    };
    for (op_index, op) in ops.iter().enumerate() {
        let (element_id, base_version, raw, is_delete) = match op {
            Op::Create { client_id, element } => (
                client_id
                    .as_ref()
                    .and_then(|c| mapped.get(c).cloned())
                    .unwrap_or_else(|| ids.new_id().to_string()),
                0,
                Some(element),
                false,
            ),
            Op::Update {
                element_id,
                base_version,
                element,
            } => (element_id.clone(), *base_version, Some(element), false),
            Op::Delete {
                element_id,
                base_version,
            } => (element_id.clone(), *base_version, None, true),
        };
        let existing = conn
            .query_row(
                &format!("SELECT {ROW_COLUMNS} FROM whiteboard_elements WHERE board_id=?1 AND element_id=?2"),
                (&board.id, &element_id),
                row,
            )
            .optional()?;
        let mut reject = |reason: &str| {
            rejected.push(
                &board.project_id,
                &board.id,
                op_index,
                &element_id,
                reason,
                existing.as_ref(),
            );
        };
        if !matches!(op, Op::Create { .. }) && existing.is_none() {
            reject("NOT_FOUND");
            continue;
        }
        if existing.as_ref().is_some_and(|r| r.author_kind == "human") {
            reject("HUMAN_AUTHORED_ELEMENT");
            continue;
        }
        if base_version != existing.as_ref().map_or(0, |r| r.version) {
            reject("STALE_ELEMENT");
            continue;
        }
        let version = existing.as_ref().map_or(0, |r| r.version) + 1;
        if version >= 2_147_483_647 {
            reject("VERSION_LIMIT");
            continue;
        }
        let mut index = existing.as_ref().and_then(|r| r.index.clone());
        if existing.is_none() {
            let next = key_between(last_index.as_deref(), None)
                .map_err(|_| AccessError::new(409, "INVALID_BOARD_INDEX"))?;
            if next.len() > 256 {
                return Err(AccessError::new(409, "INDEX_LIMIT"));
            }
            index = Some(next);
        }
        let nonce = rand_int();
        let mut data = base_defaults();
        if let Some(r) = &existing {
            data.extend(r.data.clone());
        }
        if let Some(raw) = raw {
            data.extend(references(raw, mapped).map_err(|e| bad(e.code()))?);
        }
        data.insert("id".into(), json!(element_id));
        data.insert("version".into(), json!(version));
        data.insert("versionNonce".into(), json!(nonce));
        data.insert("index".into(), json!(index));
        data.insert(
            "isDeleted".into(),
            json!(is_delete || existing.as_ref().is_some_and(|r| r.is_deleted)),
        );
        let seed = existing
            .as_ref()
            .and_then(|r| r.data.get("seed"))
            .filter(|s| !s.is_null())
            .cloned()
            .unwrap_or_else(|| json!(rand_int()));
        data.insert("seed".into(), seed);
        data.insert("updated".into(), json!(now.unix_ms()));
        if is_delete {
            // A tombstone introduces no client scene data: keep the stored fields, including legacy
            // ones and elements above the stricter agent input cap.
            let mut tomb = existing
                .as_ref()
                .map(|r| r.data.clone())
                .unwrap_or_default();
            for k in [
                "id",
                "type",
                "version",
                "versionNonce",
                "index",
                "isDeleted",
                "updated",
            ] {
                tomb.insert(k.into(), data[k].clone());
            }
            data = tomb;
        } else {
            complete(&mut data, raw);
            let wire = WireElement {
                id: element_id.clone(),
                version,
                version_nonce: nonce,
                index: index.clone(),
                is_deleted: data["isDeleted"] == true,
                data: data.clone(),
            };
            let checked = rendered(&data);
            let too_big = Value::Object(data.clone()).to_string().len() > ELEMENT_BYTES;
            match checked {
                Some(clean) if !cboard_core::board::element_invalid(&wire) && !too_big => {
                    data = clean;
                }
                _ => {
                    reject("INVALID_ELEMENT");
                    continue;
                }
            }
        }
        let is_deleted = data["isDeleted"] == true;
        let written = write_agent_element(
            conn,
            &board.id,
            agent_id,
            &element_id,
            version,
            nonce,
            index.as_deref(),
            is_deleted,
            &Value::Object(data),
        );
        match written {
            Ok(_) => {}
            Err(e) if element_error_reason(&e).is_some() => {
                reject("INVALID_ELEMENT");
                continue;
            }
            Err(e) => return Err(e.into()),
        }
        if existing.is_none() {
            last_index = index;
        }
        let mut entry = json!({"op_index": op_index, "id": element_id, "version": version});
        if let Op::Create {
            client_id: Some(c), ..
        } = op
        {
            entry["client_id"] = json!(c);
        }
        accepted.push(entry);
    }
    Ok(json!({
        "accepted": accepted,
        "rejected": rejected.list,
        "seq": board_seq(conn, &board.id)?,
    }))
}
