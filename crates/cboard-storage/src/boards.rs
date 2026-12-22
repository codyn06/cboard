//! Board storage (packages/board-sync store.ts, http.ts and the element write of agent.ts): access
//! mode, board lists, scene reads by seq, the human ops batch with the version/tie rules, the agent
//! element write, and image files with the project quota. The triggers of migration 0001 are the
//! backstop for every rule (CB403 human boards, CB409 versions, CB400 size, CB413 quota, CB451).

use crate::DbError;
use cboard_core::{
    board::{decide_accept, mode_for, AcceptDecision, AuthorKind, Mode, Stored, WireElement},
    error::DbCode,
    policy::Surface,
    time::Timestamp,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// A board id as the Node server accepted it: any UUID text (case-insensitive), stored lowercase.
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardAccess {
    pub board_id: String,
    pub project_id: String,
    pub surface: Surface,
    /// `None`: the caller may not see this board.
    pub mode: Option<Mode>,
}

fn surface(s: &str) -> Surface {
    if s == "ai" {
        Surface::Ai
    } else {
        Surface::Human
    }
}

/// Board, project and the caller's membership (store.ts boardAccess). `None`: no such board.
pub fn board_access(
    conn: &Connection,
    board_id: &str,
    user: Option<&str>,
) -> Result<Option<BoardAccess>, DbError> {
    if !is_uuid(board_id) {
        return Ok(None);
    }
    let board_id = board_id.to_ascii_lowercase();
    let user = user.map(str::to_ascii_lowercase);
    let row = conn
        .query_row(
            "SELECT b.project_id, b.surface, b.archived, p.visibility, m.role, p.archived_at IS NOT NULL
               FROM whiteboards b JOIN projects p ON p.id = b.project_id
               LEFT JOIN project_members m
                 ON m.project_id = b.project_id AND m.user_id = ?2 AND m.removed_at IS NULL
              WHERE b.id = ?1",
            (&board_id, &user),
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(
        |(project_id, s, archived, visibility, role, project_archived)| BoardAccess {
            board_id: board_id.clone(),
            project_id,
            surface: surface(&s),
            mode: mode_for(role.as_deref(), &visibility, archived || project_archived),
        },
    ))
}

/// The caller's mode for a whole project (store.ts projectMode).
pub fn project_mode(
    conn: &Connection,
    project_id: &str,
    user: Option<&str>,
) -> Result<Option<Mode>, DbError> {
    if !is_uuid(project_id) {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT p.visibility, m.role, p.archived_at IS NOT NULL FROM projects p
               LEFT JOIN project_members m
                 ON m.project_id = p.id AND m.user_id = ?2 AND m.removed_at IS NULL
              WHERE p.id = ?1",
            (
                project_id.to_ascii_lowercase(),
                user.map(str::to_ascii_lowercase),
            ),
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(row.and_then(|(v, role, archived)| mode_for(role.as_deref(), &v, archived)))
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoardRow {
    pub id: String,
    pub surface: Surface,
    pub name: String,
    pub source_board_ids: Option<Vec<String>>,
}

/// Non-archived boards of a project, human first (http.ts:119).
pub fn list_boards(conn: &Connection, project_id: &str) -> Result<Vec<BoardRow>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT id, surface, name, source_board_ids FROM whiteboards
          WHERE project_id = ?1 AND NOT archived ORDER BY surface DESC, created_at, id",
    )?;
    let rows = stmt
        .query_map([project_id.to_ascii_lowercase()], |r| {
            let src: Option<String> = r.get(3)?;
            Ok(BoardRow {
                id: r.get(0)?,
                surface: surface(&r.get::<_, String>(1)?),
                name: r.get(2)?,
                source_board_ids: src.and_then(|s| serde_json::from_str(&s).ok()),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn board_seq(conn: &Connection, board_id: &str) -> Result<i64, DbError> {
    Ok(conn
        .query_row(
            "SELECT seq FROM whiteboard_seq WHERE board_id = ?1",
            [board_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

/// One stored element row.
#[derive(Debug, Clone)]
struct ElementRow {
    element_id: String,
    version: i64,
    version_nonce: i64,
    index: Option<String>,
    is_deleted: bool,
    data: Map<String, Value>,
    author_kind: AuthorKind,
    last_editor_kind: AuthorKind,
    seq: i64,
}

const ELEMENT_COLUMNS: &str =
    "element_id, version, version_nonce, \"index\", is_deleted, data, author_kind, last_editor_kind, seq";

fn element_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ElementRow> {
    let data: String = r.get(5)?;
    let kind = |i| -> rusqlite::Result<AuthorKind> {
        let s: String = r.get(i)?;
        Ok(AuthorKind::parse(&s).unwrap_or(AuthorKind::Human))
    };
    Ok(ElementRow {
        element_id: r.get(0)?,
        version: r.get(1)?,
        version_nonce: r.get(2)?,
        index: r.get(3)?,
        is_deleted: r.get(4)?,
        data: match serde_json::from_str(&data) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        },
        author_kind: kind(6)?,
        last_editor_kind: kind(7)?,
        seq: r.get(8)?,
    })
}

impl ElementRow {
    /// The wire copy: the stored JSON with the sync columns authoritative over it (toWire).
    fn wire(&self) -> Value {
        let mut m = self.data.clone();
        m.insert("id".into(), self.element_id.clone().into());
        m.insert("version".into(), self.version.into());
        m.insert("versionNonce".into(), self.version_nonce.into());
        m.insert(
            "index".into(),
            self.index.clone().map_or(Value::Null, Value::String),
        );
        m.insert("isDeleted".into(), self.is_deleted.into());
        Value::Object(m)
    }

    fn meta(&self) -> Value {
        json!({
            "authorKind": self.author_kind.as_str(),
            "lastEditorKind": self.last_editor_kind.as_str(),
            "seq": self.seq,
        })
    }
}

/// Elements with their server-assigned metadata and the board seq they are consistent with.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementSet {
    pub seq: i64,
    pub elements: Vec<Value>,
    pub meta: Map<String, Value>,
}

impl ElementSet {
    /// `{seq, elements, meta}` merged into a snapshot or delta message.
    pub fn fields(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("seq".into(), self.seq.into());
        m.insert("elements".into(), Value::Array(self.elements.clone()));
        m.insert("meta".into(), Value::Object(self.meta.clone()));
        m
    }
}

fn rows_since(conn: &Connection, board_id: &str, since: i64) -> Result<Vec<ElementRow>, DbError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ELEMENT_COLUMNS} FROM whiteboard_elements WHERE board_id = ?1 AND seq > ?2 ORDER BY seq"
    ))?;
    let rows = stmt
        .query_map((board_id, since), element_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn collect(seq: i64, rows: &[ElementRow]) -> ElementSet {
    ElementSet {
        seq,
        elements: rows.iter().map(ElementRow::wire).collect(),
        meta: rows
            .iter()
            .map(|r| (r.element_id.clone(), r.meta()))
            .collect(),
    }
}

/// Full scene when `last_seq` is `None` or ahead of the board, otherwise the elements
/// changed after it (tombstones included). Call inside one read transaction for a consistent pair.
pub fn snapshot(
    conn: &Connection,
    board_id: &str,
    last_seq: Option<i64>,
) -> Result<ElementSet, DbError> {
    let seq = board_seq(conn, board_id)?;
    let since = match last_seq {
        Some(s) if s <= seq => s,
        _ => -1,
    };
    Ok(collect(seq, &rows_since(conn, board_id, since)?))
}

#[derive(Debug, Clone, PartialEq)]
pub struct HelloSnapshot {
    pub mode: Mode,
    pub snapshot: ElementSet,
}

/// Access check and snapshot in one read transaction (for WS `hello`).
/// Returns `Ok(None)` without reading elements when the board does not exist or access is denied.
pub fn hello_read(
    conn: &Connection,
    board_id: &str,
    user: Option<&str>,
    last_seq: Option<i64>,
) -> Result<Option<HelloSnapshot>, DbError> {
    let Some(access) = board_access(conn, board_id, user)? else {
        return Ok(None);
    };
    let Some(mode) = access.mode else {
        return Ok(None);
    };
    let snapshot = snapshot(conn, &access.board_id, last_seq)?;
    Ok(Some(HelloSnapshot { mode, snapshot }))
}

/// Rows changed after `since` with the seq they are consistent with (changesSince).
pub fn changes_since(conn: &Connection, board_id: &str, since: i64) -> Result<ElementSet, DbError> {
    snapshot(conn, board_id, Some(since))
}

fn stored_rows(
    conn: &Connection,
    board_id: &str,
    ids: &[&str],
) -> Result<HashMap<String, ElementRow>, DbError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ELEMENT_COLUMNS} FROM whiteboard_elements
          WHERE board_id = ?1 AND element_id IN (SELECT value FROM json_each(?2))"
    ))?;
    let rows = stmt
        .query_map(
            (board_id, Value::from(ids.to_vec()).to_string()),
            element_row,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .map(|r| (r.element_id.clone(), r))
        .collect())
}

/// Current stored copies of `ids` (wire form) plus the board seq, for refused batches.
pub fn current(
    conn: &Connection,
    board_id: &str,
    ids: &[&str],
) -> Result<(i64, HashMap<String, Value>), DbError> {
    let seq = board_seq(conn, board_id)?;
    let by_id = stored_rows(conn, board_id, ids)?
        .into_iter()
        .map(|(k, r)| (k, r.wire()))
        .collect();
    Ok((seq, by_id))
}

/// An ack that rejects every element of a batch with one reason (refusedAck).
pub fn refused_ack(
    client_op_id: &str,
    ids: &[&str],
    reason: &str,
    seq: i64,
    by_id: Option<&HashMap<String, Value>>,
) -> Value {
    let rejected: Vec<Value> = ids
        .iter()
        .map(|id| {
            let current = by_id
                .and_then(|m| m.get(*id))
                .cloned()
                .unwrap_or(Value::Null);
            json!({"id": id, "reason": reason, "current": current})
        })
        .collect();
    json!({"type": "ack", "clientOpId": client_op_id, "seq": seq, "accepted": [], "rejected": rejected})
}

#[derive(Debug)]
pub enum ApplyResult {
    Applied {
        ack: Value,
        /// element id -> seq of the row this batch wrote.
        written: HashMap<String, i64>,
    },
    /// The caller lost edit permission; nothing was written.
    Refused { mode: Option<Mode> },
}

/// Advances the board seq by one and returns it (the seq part of the 007 element trigger).
fn next_seq(conn: &Connection, board_id: &str) -> Result<i64, DbError> {
    Ok(conn.query_row(
        "UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1 RETURNING seq",
        [board_id],
        |r| r.get(0),
    )?)
}

/// A per-element write failure that rejects the element instead of failing the batch.
pub(crate) fn element_error_reason(e: &DbError) -> Option<&'static str> {
    match e {
        DbError::Coded {
            code: DbCode::BadInput,
            message,
        } if message == "too_large" => Some("too_large"),
        DbError::Sqlite(rusqlite::Error::SqliteFailure(f, Some(m)))
            if f.code == rusqlite::ErrorCode::ConstraintViolation
                && m.starts_with("CHECK constraint failed") =>
        {
            Some("invalid")
        }
        _ => None,
    }
}

/// Runs `f` inside a savepoint: rolled back (and the error returned) when it fails.
fn savepoint<T>(conn: &Connection, f: impl FnOnce() -> Result<T, DbError>) -> Result<T, DbError> {
    conn.execute_batch("SAVEPOINT element_write")?;
    match f() {
        Ok(v) => {
            conn.execute_batch("RELEASE element_write")?;
            Ok(v)
        }
        Err(e) => {
            conn.execute_batch("ROLLBACK TO element_write; RELEASE element_write")?;
            Err(e)
        }
    }
}

/// Applies one ops batch from a human socket (applyOps). Call inside the writer transaction: the
/// permission is re-read there, so no write commits after a revocation. Per element: decideAccept
/// against the stored copy; an accepted tie is stored as `stored.version + 1` and returned in the
/// ack; values the table cannot store are rejected per element (`invalid`, `too_large`).
pub fn apply_ops(
    conn: &Connection,
    now: Timestamp,
    board_id: &str,
    user: &str,
    client_op_id: &str,
    elements: &[WireElement],
) -> Result<ApplyResult, DbError> {
    let access = board_access(conn, board_id, Some(user))?;
    let mode = access.as_ref().and_then(|a| a.mode);
    let (Some(access), Some(Mode::Edit)) = (access, mode) else {
        return Ok(ApplyResult::Refused { mode });
    };
    let board_id = access.board_id.as_str();
    let user = user.to_ascii_lowercase();
    let ids: Vec<&str> = elements.iter().map(|e| e.id.as_str()).collect();
    let mut stored = stored_rows(conn, board_id, &ids)?;
    let mut written = HashMap::new();
    let (mut accepted, mut rejected) = (Vec::new(), Vec::new());
    let now = now.to_string();
    for incoming in elements {
        let row = stored.get(&incoming.id).cloned();
        let current = || row.as_ref().map_or(Value::Null, ElementRow::wire);
        if cboard_core::board::element_invalid(incoming) {
            rejected.push(json!({"id": incoming.id, "reason": "invalid", "current": current()}));
            continue;
        }
        let decision = decide_accept(
            row.as_ref().map(|r| Stored {
                version: r.version,
                version_nonce: r.version_nonce,
                last_editor_kind: r.last_editor_kind,
            }),
            incoming.version,
            incoming.version_nonce,
            AuthorKind::Human,
        );
        match (decision, &row) {
            (AcceptDecision::Duplicate, Some(r)) => {
                accepted.push(json!({"id": incoming.id, "version": r.version}));
                continue;
            }
            (AcceptDecision::Stale, Some(_)) => {
                rejected.push(json!({"id": incoming.id, "reason": "stale", "current": current()}));
                continue;
            }
            _ => {}
        }
        let tie = row.as_ref().is_some_and(|r| r.version == incoming.version);
        let version = if tie {
            incoming.version + 1
        } else {
            incoming.version
        };
        let mut data = incoming.data.clone();
        data.insert("version".into(), version.into());
        let data = Value::Object(data).to_string();
        let write = || -> Result<ElementRow, DbError> {
            let seq = next_seq(conn, board_id)?;
            let sql = if row.is_some() {
                format!(
                    "UPDATE whiteboard_elements
                        SET version = ?3, version_nonce = ?4, \"index\" = ?5, is_deleted = ?6, data = ?7,
                            last_editor_kind = 'human', last_editor_id = ?8, last_human_edit_at = ?9, seq = ?10
                      WHERE board_id = ?1 AND element_id = ?2 RETURNING {ELEMENT_COLUMNS}"
                )
            } else {
                format!(
                    "INSERT INTO whiteboard_elements
                       (board_id, element_id, version, version_nonce, \"index\", is_deleted, data,
                        author_kind, author_id, last_editor_kind, last_editor_id, last_human_edit_at, seq)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'human', ?8, 'human', ?8, ?9, ?10)
                     RETURNING {ELEMENT_COLUMNS}"
                )
            };
            Ok(conn.query_row(
                &sql,
                rusqlite::params![
                    board_id,
                    incoming.id,
                    version,
                    incoming.version_nonce,
                    incoming.index,
                    incoming.is_deleted,
                    data,
                    user,
                    now,
                    seq
                ],
                element_row,
            )?)
        };
        let saved = match savepoint(conn, write) {
            Ok(s) => s,
            Err(e) => match element_error_reason(&e) {
                Some(reason) => {
                    rejected
                        .push(json!({"id": incoming.id, "reason": reason, "current": current()}));
                    continue;
                }
                None => return Err(e),
            },
        };
        written.insert(incoming.id.clone(), saved.seq);
        accepted.push(if tie {
            json!({"id": incoming.id, "version": saved.version, "element": saved.wire()})
        } else {
            json!({"id": incoming.id, "version": saved.version})
        });
        stored.insert(incoming.id.clone(), saved);
    }
    let ack = json!({
        "type": "ack",
        "clientOpId": client_op_id,
        "seq": board_seq(conn, board_id)?,
        "accepted": accepted,
        "rejected": rejected,
    });
    Ok(ApplyResult::Applied { ack, written })
}

/// One element written by an agent (the storage half of agent.ts applyAiBoardOps; the op
/// translation, validation and authorisation are the MCP tool's, ticket 4b). Inserts when the
/// element does not exist, otherwise updates it; the triggers refuse human boards (CB403), human
/// elements (CB403) and a version that does not increase (CB409). Returns the new board seq.
#[allow(clippy::too_many_arguments)]
pub fn write_agent_element(
    conn: &Connection,
    board_id: &str,
    agent_id: &str,
    element_id: &str,
    version: i64,
    version_nonce: i64,
    index: Option<&str>,
    is_deleted: bool,
    data: &Value,
) -> Result<i64, DbError> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM whiteboard_elements WHERE board_id = ?1 AND element_id = ?2)",
        (board_id, element_id),
        |r| r.get(0),
    )?;
    savepoint(conn, || {
        let seq = next_seq(conn, board_id)?;
        let sql = if exists {
            "UPDATE whiteboard_elements
                SET version = ?3, version_nonce = ?4, \"index\" = ?5, is_deleted = ?6, data = ?7,
                    last_editor_kind = 'agent', last_editor_id = ?8, seq = ?9
              WHERE board_id = ?1 AND element_id = ?2"
        } else {
            "INSERT INTO whiteboard_elements
               (board_id, element_id, version, version_nonce, \"index\", is_deleted, data,
                author_kind, author_id, last_editor_kind, last_editor_id, seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'agent', ?8, 'agent', ?8, ?9)"
        };
        conn.execute(
            sql,
            rusqlite::params![
                board_id,
                element_id,
                version,
                version_nonce,
                index,
                is_deleted,
                data.to_string(),
                agent_id,
                seq
            ],
        )?;
        Ok(seq)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    pub mime: String,
    pub data: Vec<u8>,
}

pub fn read_file(
    conn: &Connection,
    board_id: &str,
    sha256: &str,
) -> Result<Option<StoredFile>, DbError> {
    Ok(conn
        .query_row(
            "SELECT mime, data FROM whiteboard_files WHERE board_id = ?1 AND sha256 = ?2",
            (board_id.to_ascii_lowercase(), sha256),
            |r| {
                Ok(StoredFile {
                    mime: r.get(0)?,
                    data: r.get(1)?,
                })
            },
        )
        .optional()?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileWrite {
    Stored {
        existed: bool,
        mime: String,
        byte_size: i64,
    },
    /// The project's 50 MiB upload quota would be exceeded.
    Quota,
}

/// Idempotent insert (writeFile). The caller hashed the bytes; the trigger enforces the quota.
/// Call inside the writer transaction.
pub fn write_file(
    conn: &Connection,
    now: Timestamp,
    board_id: &str,
    sha256: &str,
    mime: &str,
    data: &[u8],
    user: &str,
) -> Result<FileWrite, DbError> {
    let board_id = board_id.to_ascii_lowercase();
    let found = conn
        .query_row(
            "SELECT mime, byte_size FROM whiteboard_files WHERE board_id = ?1 AND sha256 = ?2",
            (&board_id, sha256),
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?;
    if let Some((mime, byte_size)) = found {
        return Ok(FileWrite::Stored {
            existed: true,
            mime,
            byte_size,
        });
    }
    let inserted = conn.execute(
        "INSERT INTO whiteboard_files (board_id, sha256, mime, byte_size, data, created_by, author_kind, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'human', ?7)",
        rusqlite::params![
            board_id,
            sha256,
            mime,
            data.len() as i64,
            data,
            user.to_ascii_lowercase(),
            now.to_string()
        ],
    );
    match inserted.map_err(DbError::from) {
        Ok(_) => Ok(FileWrite::Stored {
            existed: false,
            mime: mime.to_owned(),
            byte_size: data.len() as i64,
        }),
        Err(DbError::Coded {
            code: DbCode::Quota,
            ..
        }) => Ok(FileWrite::Quota),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod oracle {
    use super::*;
    use crate::Db;
    use cboard_core::{ids::Id, seams::SystemIdGen};

    /// Baseline 3-reader sequence:
    /// 1. `BEGIN; board_access; COMMIT` (short-circuits on `None` or `mode == None`)
    /// 2. If `last_cursor.is_none()`: `BEGIN; board_seq; COMMIT` -> `*last_cursor = Some(s)`
    /// 3. `BEGIN; snapshot; COMMIT`
    fn hello_read_three_txn(
        db: &Db,
        board_id: &str,
        user: Option<&str>,
        last_seq: Option<i64>,
        last_cursor: &mut Option<i64>,
    ) -> Result<Option<HelloSnapshot>, DbError> {
        let access = {
            let conn = db.reader()?;
            conn.execute_batch("BEGIN")?;
            let r = board_access(&conn, board_id, user);
            let _ = conn.execute_batch("COMMIT");
            r?
        };
        let Some(access) = access else {
            return Ok(None);
        };
        let Some(mode) = access.mode else {
            return Ok(None);
        };
        if last_cursor.is_none() {
            let conn = db.reader()?;
            conn.execute_batch("BEGIN")?;
            let r = board_seq(&conn, &access.board_id);
            let _ = conn.execute_batch("COMMIT");
            *last_cursor = Some(r?);
        }
        let snap = {
            let conn = db.reader()?;
            conn.execute_batch("BEGIN")?;
            let r = snapshot(&conn, &access.board_id, last_seq);
            let _ = conn.execute_batch("COMMIT");
            r?
        };
        Ok(Some(HelloSnapshot {
            mode,
            snapshot: snap,
        }))
    }

    /// Optimized 1-reader sequence using `hello_read`.
    fn hello_read_one_txn(
        db: &Db,
        board_id: &str,
        user: Option<&str>,
        last_seq: Option<i64>,
        last_cursor: &mut Option<i64>,
    ) -> Result<Option<HelloSnapshot>, DbError> {
        let res = {
            let conn = db.reader()?;
            conn.execute_batch("BEGIN")?;
            let r = hello_read(&conn, board_id, user, last_seq);
            let _ = conn.execute_batch("COMMIT");
            r?
        };
        if let Some(hs) = &res {
            if last_cursor.is_none() {
                *last_cursor = Some(hs.snapshot.seq);
            }
        }
        Ok(res)
    }

    fn rect_el(id: &str, version: i64, nonce: i64, is_deleted: bool) -> WireElement {
        let v = json!({
            "id": id,
            "type": "rectangle",
            "x": 1,
            "y": 2,
            "width": 10,
            "height": 10,
            "version": version,
            "versionNonce": nonce,
            "index": "a0",
            "isDeleted": is_deleted,
        });
        WireElement {
            id: id.to_owned(),
            version,
            version_nonce: nonce,
            index: Some("a0".into()),
            is_deleted,
            data: v.as_object().unwrap().clone(),
        }
    }

    fn make_user(db: &Db, now: Timestamp, name: &str) -> String {
        let id = Id::new_v7().to_string();
        db.write(|c| {
            c.execute(
                "INSERT INTO users(id, display_name, created_at) VALUES (?1, ?2, ?3)",
                (&id, name, now.to_string()),
            )?;
            Ok::<(), DbError>(())
        })
        .unwrap();
        id
    }

    fn add_member(db: &Db, project: &str, user: &str, role: &str, removed_at: Option<&str>) {
        db.write(|c| {
            c.execute(
                "INSERT INTO project_members(project_id, user_id, role, removed_at)
                 VALUES (?1, ?2, ?3, ?4)",
                (project, user, role, removed_at),
            )?;
            Ok::<(), DbError>(())
        })
        .unwrap();
    }

    #[test]
    fn hello_read_matches_three_txn_oracle_exhaustively() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("oracle.db")).unwrap();
        crate::migrate::migrate(&db).unwrap();
        let now = Timestamp::from_unix_ms(1_800_000_000_000);

        let owner = make_user(&db, now, "Owner");
        let admin = make_user(&db, now, "Admin");
        let editor = make_user(&db, now, "Editor");
        let viewer = make_user(&db, now, "Viewer");
        let removed = make_user(&db, now, "Removed");
        let outsider = make_user(&db, now, "Outsider");

        // Private project with populated human board, empty AI board, and archived board.
        let priv_proj = crate::projects::create(&db, &SystemIdGen, now, &owner, "Priv", "private")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        add_member(&db, &priv_proj, &admin, "admin", None);
        add_member(&db, &priv_proj, &editor, "editor", None);
        add_member(&db, &priv_proj, &viewer, "viewer", None);
        add_member(
            &db,
            &priv_proj,
            &removed,
            "editor",
            Some("2026-01-01T00:00:00Z"),
        );

        let (priv_human, priv_ai): (String, String) = {
            let conn = db.reader().unwrap();
            let get = |surface: &str| -> String {
                conn.query_row(
                    "SELECT id FROM whiteboards WHERE project_id = ?1 AND surface = ?2",
                    (&priv_proj, surface),
                    |r| r.get(0),
                )
                .unwrap()
            };
            (get("human"), get("ai"))
        };
        let priv_archived_board = Id::new_v7().to_string();
        db.write(|c| {
            c.execute(
                "INSERT INTO whiteboards(id, project_id, surface, name, archived, created_by, created_by_kind, created_at)
                 VALUES (?1, ?2, 'human', 'ArchivedBoard', 1, ?3, 'human', ?4)",
                (&priv_archived_board, &priv_proj, &owner, now.to_string()),
            )?;
            Ok::<(), DbError>(())
        })
        .unwrap();

        // Populate priv_human with 4 ops (seq 1..=4, seq 4 is tombstone of e1).
        db.write(|c| {
            for (op_id, el) in [
                ("op-1", rect_el("e1", 1, 1, false)),
                ("op-2", rect_el("e2", 1, 1, false)),
                ("op-3", rect_el("e3", 1, 1, false)),
                ("op-4", rect_el("e1", 2, 2, true)),
            ] {
                match apply_ops(c, now, &priv_human, &owner, op_id, &[el])? {
                    ApplyResult::Applied { .. } => {}
                    ApplyResult::Refused { mode } => panic!("refused: {mode:?}"),
                }
            }
            Ok::<(), DbError>(())
        })
        .unwrap();

        // Archived private project with a board.
        let arch_proj = crate::projects::create(&db, &SystemIdGen, now, &owner, "Arch", "private")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let arch_board: String = db
            .reader()
            .unwrap()
            .query_row(
                "SELECT id FROM whiteboards WHERE project_id = ?1 AND surface = 'human'",
                [&arch_proj],
                |r| r.get(0),
            )
            .unwrap();
        crate::projects::archive(&db, &SystemIdGen, now, &owner, &arch_proj).unwrap();

        // Public project with a board.
        let pub_proj = crate::projects::create(&db, &SystemIdGen, now, &owner, "Pub", "public")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let pub_board: String = db
            .reader()
            .unwrap()
            .query_row(
                "SELECT id FROM whiteboards WHERE project_id = ?1 AND surface = 'human'",
                [&pub_proj],
                |r| r.get(0),
            )
            .unwrap();

        let missing_uuid = Id::new_v7().to_string();
        let priv_human_upper = priv_human.to_ascii_uppercase();
        let owner_upper = owner.to_ascii_uppercase();

        let boards: Vec<&str> = vec![
            &priv_human,
            &priv_human_upper,
            &priv_ai,
            &priv_archived_board,
            &arch_board,
            &pub_board,
            &missing_uuid,
            "not-a-uuid",
        ];
        let users: Vec<Option<&str>> = vec![
            None,
            Some(&owner),
            Some(&owner_upper),
            Some(&admin),
            Some(&editor),
            Some(&viewer),
            Some(&removed),
            Some(&outsider),
        ];
        let last_seqs = [
            None,
            Some(0),
            Some(1),
            Some(2),
            Some(4),
            Some(5),
            Some(i64::MAX),
        ];
        let init_cursors = [None, Some(0), Some(1), Some(4)];

        let mut checks = 0usize;
        for &b in &boards {
            for &u in &users {
                for &ls in &last_seqs {
                    for &ic in &init_cursors {
                        let mut c_ref = ic;
                        let mut c_opt = ic;
                        let r_ref = hello_read_three_txn(&db, b, u, ls, &mut c_ref).unwrap();
                        let r_opt = hello_read_one_txn(&db, b, u, ls, &mut c_opt).unwrap();
                        assert_eq!(
                            (r_opt, c_opt),
                            (r_ref, c_ref),
                            "mismatch for board={b} user={u:?} last_seq={ls:?} init_cursor={ic:?}"
                        );
                        checks += 1;
                    }
                }
            }
        }
        assert_eq!(
            checks,
            boards.len() * users.len() * last_seqs.len() * init_cursors.len()
        );
    }
}
