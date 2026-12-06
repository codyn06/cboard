//! Bidirectional mapping between local SQLite project rows and a per-project `LoroDoc`.
//!
//! Root Loro maps:
//! - `project`: `{ id, title, visibility, archived_at, archived_visibility }`
//! - `boards`: keyed by `board_id` -> JSON metadata
//! - `board_elements`: keyed by `{board_id}/{element_id}` -> JSON element row
//! - `board_files`: keyed by `{board_id}/{sha256}` -> JSON metadata (bytes sync via blob HTTP)
//! - `graph_contributions`: keyed by `contribution_id` -> JSON `{ actor_id, payload }`
//! - `graph_public`: keyed by `node_id` -> JSON `{ is_public, set_by_kind, set_by, set_at }`
//! - `journal`: keyed by `entry_id` -> JSON journal row

use crate::SyncError;
use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_storage::{
    graph::contributions::{submit_contribution, Contributor},
    Db,
};
use loro::{LoroDoc, LoroMap, LoroValue};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingBlob {
    pub board_id: String,
    pub sha256: String,
    pub mime: String,
    pub author_kind: String,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct ProjectionOutcome {
    pub project_id: String,
    pub changed_boards: Vec<String>,
    pub missing_blobs: Vec<MissingBlob>,
}

pub fn load_doc(snapshot: &[u8], peer_id: u64) -> Result<LoroDoc, SyncError> {
    let doc = LoroDoc::new();
    doc.set_peer_id(peer_id)
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    if !snapshot.is_empty() {
        doc.import(snapshot)
            .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    }
    Ok(doc)
}

fn map_get_str(map: &LoroMap, key: &str) -> Option<String> {
    match map.get(key) {
        Some(loro::ValueOrContainer::Value(LoroValue::String(s))) => Some(s.to_string()),
        _ => None,
    }
}

fn map_set_if_changed(map: &LoroMap, key: &str, value: &str) -> Result<bool, SyncError> {
    if map_get_str(map, key).as_deref() == Some(value) {
        return Ok(false);
    }
    map.insert(key, value)
        .map_err(|e| SyncError::Loro(format!("{e:?}")))?;
    Ok(true)
}

fn map_entries(map: &LoroMap) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    map.for_each(|k, v| {
        if let loro::ValueOrContainer::Value(LoroValue::String(s)) = v {
            if let Ok(parsed) = serde_json::from_str::<Value>(s.as_str()) {
                out.push((k.to_owned(), parsed));
            }
        }
    });
    out
}

/// Captures a local graph contribution payload into `doc` so peers can replay it via
/// `submit_contribution` without colliding on local `graph_revision` numbers.
pub fn record_contribution_in_doc(
    doc: &LoroDoc,
    contribution_id: &str,
    actor_id: &str,
    payload: &Value,
) -> Result<bool, SyncError> {
    let map = doc.get_map("graph_contributions");
    let encoded = json!({
        "actor_id": actor_id.to_ascii_lowercase(),
        "recorded_at": SystemClock.now().to_string(),
        "payload": payload,
    })
    .to_string();
    let changed = map_set_if_changed(&map, contribution_id, &encoded)?;
    if changed {
        doc.commit();
    }
    Ok(changed)
}

/// Captures the current SQLite state of `project_id` into `doc`. Only writes keys whose serialized
/// values changed, so repeated calls produce zero duplicate Loro operations.
pub fn capture_project_into_doc(
    conn: &Connection,
    project_id: &str,
    doc: &LoroDoc,
) -> Result<bool, SyncError> {
    let mut dirty = false;

    // 1. Project metadata
    let proj: Option<(String, String, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT title, visibility, archived_at, archived_visibility FROM projects WHERE id = ?1",
            [project_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((title, visibility, archived_at, archived_visibility)) = proj else {
        return Err(SyncError::NotFound(format!("project {project_id}")));
    };
    let proj_map = doc.get_map("project");
    dirty |= map_set_if_changed(&proj_map, "id", project_id)?;
    dirty |= map_set_if_changed(&proj_map, "title", &title)?;
    dirty |= map_set_if_changed(&proj_map, "visibility", &visibility)?;
    dirty |= map_set_if_changed(
        &proj_map,
        "archived_at",
        archived_at.as_deref().unwrap_or(""),
    )?;
    dirty |= map_set_if_changed(
        &proj_map,
        "archived_visibility",
        archived_visibility.as_deref().unwrap_or(""),
    )?;

    // 2. Whiteboards
    let boards_map = doc.get_map("boards");
    {
        let mut stmt = conn.prepare(
            "SELECT id, surface, name, archived, created_by, created_by_kind, source_board_ids, created_at
               FROM whiteboards WHERE project_id = ?1 ORDER BY (surface = 'ai'), created_at, id",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? != 0,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
            ))
        })?;
        for row in rows {
            let (id, surface, name, archived, created_by, created_by_kind, src_ids, created_at) =
                row?;
            let src_val = src_ids
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or(Value::Null);
            let encoded = json!({
                "id": id,
                "surface": surface,
                "name": name,
                "archived": archived,
                "created_by": created_by,
                "created_by_kind": created_by_kind,
                "source_board_ids": src_val,
                "created_at": created_at,
            })
            .to_string();
            dirty |= map_set_if_changed(&boards_map, &id, &encoded)?;
        }
    }

    // 3. Whiteboard elements
    let elems_map = doc.get_map("board_elements");
    {
        let mut stmt = conn.prepare(
            "SELECT e.board_id, e.element_id, e.version, e.version_nonce, e.\"index\", e.is_deleted,
                    e.data, e.author_kind, e.author_id, e.last_editor_kind, e.last_editor_id,
                    e.last_human_edit_at, e.derived_from
               FROM whiteboard_elements e
               JOIN whiteboards b ON b.id = e.board_id
              WHERE b.project_id = ?1
              ORDER BY e.board_id, e.seq",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)? != 0,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
            ))
        })?;
        for row in rows {
            let (
                board_id,
                element_id,
                version,
                version_nonce,
                index,
                is_deleted,
                data_str,
                author_kind,
                author_id,
                last_editor_kind,
                last_editor_id,
                last_human_edit_at,
                derived_from,
            ) = row?;
            let data_val: Value = serde_json::from_str(&data_str)
                .unwrap_or_else(|_| Value::Object(Default::default()));
            let derived_val = derived_from
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or(Value::Null);
            let key = format!("{board_id}/{element_id}");
            let encoded = json!({
                "board_id": board_id,
                "element_id": element_id,
                "version": version,
                "version_nonce": version_nonce,
                "index": index,
                "is_deleted": is_deleted,
                "data": data_val,
                "author_kind": author_kind,
                "author_id": author_id,
                "last_editor_kind": last_editor_kind,
                "last_editor_id": last_editor_id,
                "last_human_edit_at": last_human_edit_at,
                "derived_from": derived_val,
            })
            .to_string();
            dirty |= map_set_if_changed(&elems_map, &key, &encoded)?;
        }
    }

    // 4. Whiteboard file metadata (binary bytes sync via relay blob HTTP endpoints)
    let files_map = doc.get_map("board_files");
    {
        let mut stmt = conn.prepare(
            "SELECT f.board_id, f.sha256, f.mime, f.byte_size, f.created_by, f.author_kind, f.created_at
               FROM whiteboard_files f
               JOIN whiteboards b ON b.id = f.board_id
              WHERE b.project_id = ?1",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        for row in rows {
            let (board_id, sha256, mime, byte_size, created_by, author_kind, created_at) = row?;
            let key = format!("{board_id}/{sha256}");
            let encoded = json!({
                "board_id": board_id,
                "sha256": sha256,
                "mime": mime,
                "byte_size": byte_size,
                "created_by": created_by,
                "author_kind": author_kind,
                "created_at": created_at,
            })
            .to_string();
            dirty |= map_set_if_changed(&files_map, &key, &encoded)?;
        }
    }

    // 5. Graph public marks (tombstone keys removed locally so unmarks sync cleanly)
    let pub_map = doc.get_map("graph_public");
    {
        let mut present = BTreeSet::new();
        let mut stmt = conn.prepare(
            "SELECT node_id, set_by_kind, set_by, set_at FROM graph_node_public WHERE project_id = ?1",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (node_id, set_by_kind, set_by, set_at) = row?;
            present.insert(node_id.clone());
            let encoded = json!({
                "is_public": true,
                "set_by_kind": set_by_kind,
                "set_by": set_by,
                "set_at": set_at,
            })
            .to_string();
            dirty |= map_set_if_changed(&pub_map, &node_id, &encoded)?;
        }
        for (existing_id, existing_val) in map_entries(&pub_map) {
            if !present.contains(&existing_id) && existing_val["is_public"].as_bool() == Some(true)
            {
                let tombstone = json!({ "is_public": false }).to_string();
                dirty |= map_set_if_changed(&pub_map, &existing_id, &tombstone)?;
            }
        }
    }

    // 6. Journal entries
    let journal_map = doc.get_map("journal");
    {
        let mut stmt = conn.prepare(
            "SELECT id, journal, author_kind, author_id, kind, title, body_md, tags,
                    done_at, archived_at, created_at, updated_at
               FROM journal_entries WHERE project_id = ?1 ORDER BY created_at, id",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, String>(11)?,
            ))
        })?;
        for row in rows {
            let (
                id,
                journal,
                author_kind,
                author_id,
                kind,
                title,
                body_md,
                tags_str,
                done_at,
                archived_at,
                created_at,
                updated_at,
            ) = row?;
            let tags: Value = serde_json::from_str(&tags_str).unwrap_or_else(|_| json!([]));
            let encoded = json!({
                "id": id,
                "journal": journal,
                "author_kind": author_kind,
                "author_id": author_id,
                "kind": kind,
                "title": title,
                "body_md": body_md,
                "tags": tags,
                "done_at": done_at,
                "archived_at": archived_at,
                "created_at": created_at,
                "updated_at": updated_at,
            })
            .to_string();
            dirty |= map_set_if_changed(&journal_map, &id, &encoded)?;
        }
    }

    if dirty {
        doc.commit();
    }
    Ok(dirty)
}

fn advance_board_seq(conn: &Connection, board_id: &str) -> Result<i64, SyncError> {
    Ok(conn.query_row(
        "UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1 RETURNING seq",
        [board_id],
        |r| r.get(0),
    )?)
}

/// Projects the converged state of `doc` back into local SQLite idempotently while respecting
/// every SQLite trigger (monotonic `whiteboard_seq` / `version`, immutable element author,
/// append-only graph via `submit_contribution` replay, and frozen archived journal entries).
pub fn project_doc_to_sqlite(
    db: &Db,
    doc: &LoroDoc,
    local_user_id: &str,
) -> Result<ProjectionOutcome, SyncError> {
    let proj_map = doc.get_map("project");
    let project_id = map_get_str(&proj_map, "id")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SyncError::Protocol("sync doc missing project.id".into()))?;
    let title = map_get_str(&proj_map, "title").unwrap_or_else(|| "Synced Project".into());
    let visibility = map_get_str(&proj_map, "visibility").unwrap_or_else(|| "private".into());
    let archived_at = map_get_str(&proj_map, "archived_at").filter(|s| !s.is_empty());
    let archived_visibility =
        map_get_str(&proj_map, "archived_visibility").filter(|s| !s.is_empty());

    let mut boards = map_entries(&doc.get_map("boards"));
    boards.sort_by_key(|(_, v)| usize::from(v["surface"].as_str() == Some("ai")));
    let elements = map_entries(&doc.get_map("board_elements"));
    let files = map_entries(&doc.get_map("board_files"));
    let contributions = map_entries(&doc.get_map("graph_contributions"));
    let public_marks = map_entries(&doc.get_map("graph_public"));
    let journal_rows = map_entries(&doc.get_map("journal"));

    let mut changed_boards = BTreeSet::new();
    let mut missing_blobs = Vec::new();
    let mut unseen_contribs: Vec<(String, String, String, Value)> = Vec::new();

    db.write(|conn| -> Result<(), SyncError> {
        let exists: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1)",
            [&project_id],
            |r| r.get(0),
        )?;
        if !exists {
            conn.execute(
                "INSERT INTO projects(id, title, visibility, owner_id, archived_at, archived_visibility)
                 VALUES (?1, ?2, ?3, ?4, NULL, NULL)",
                params![project_id, title, visibility, local_user_id],
            )?;
            conn.execute(
                "INSERT OR IGNORE INTO project_members(project_id, user_id, role, removed_at)
                 VALUES (?1, ?2, 'owner', NULL)",
                params![project_id, local_user_id],
            )?;
        } else {
            conn.execute(
                "UPDATE projects SET title = ?2, visibility = ?3 WHERE id = ?1",
                params![project_id, title, visibility],
            )?;
        }

        // Propagate remote project restore (archived -> unarchived) before checking archived guard.
        let locally_archived: bool = conn.query_row(
            "SELECT archived_at IS NOT NULL FROM projects WHERE id = ?1",
            [&project_id],
            |r| r.get(0),
        )?;
        if locally_archived {
            if archived_at.is_none() {
                conn.execute(
                    "UPDATE projects SET archived_at = NULL, archived_visibility = NULL WHERE id = ?1",
                    [&project_id],
                )?;
            } else {
                return Ok(());
            }
        }

        // 1. Whiteboards (human before AI)
        for (_, row) in &boards {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let surface = row["surface"].as_str().unwrap_or("human");
            let name = row["name"].as_str().unwrap_or("Board");
            let archived = i64::from(row["archived"].as_bool().unwrap_or(false));
            let created_by = row["created_by"].as_str().unwrap_or(local_user_id);
            let created_by_kind = row["created_by_kind"].as_str().unwrap_or("system");
            let src_ids = match &row["source_board_ids"] {
                Value::Array(_) => Some(row["source_board_ids"].to_string()),
                _ => None,
            };
            let created_at = row["created_at"]
                .as_str()
                .unwrap_or("2026-01-01T00:00:00.000Z");

            let board_exists: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM whiteboards WHERE id = ?1)",
                [id],
                |r| r.get(0),
            )?;
            if !board_exists {
                conn.execute(
                    "INSERT INTO whiteboards
                       (id, project_id, surface, name, archived, created_by, created_by_kind,
                        source_board_ids, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        id,
                        project_id,
                        surface,
                        name,
                        archived,
                        created_by,
                        created_by_kind,
                        src_ids,
                        created_at
                    ],
                )?;
                changed_boards.insert(id.to_owned());
            } else {
                let updated = conn.execute(
                    "UPDATE whiteboards SET name = ?2, archived = ?3, source_board_ids = ?4
                      WHERE id = ?1 AND (name <> ?2 OR archived <> ?3 OR coalesce(source_board_ids, '') <> coalesce(?4, ''))",
                    params![id, name, archived, src_ids],
                )?;
                if updated > 0 {
                    changed_boards.insert(id.to_owned());
                }
            }
        }

        // 2. Whiteboard elements (bump version to max(local, remote) + 1; preserve immutable author)
        for (_, row) in &elements {
            let (Some(board_id), Some(element_id)) =
                (row["board_id"].as_str(), row["element_id"].as_str())
            else {
                continue;
            };
            let remote_ver = row["version"].as_i64().unwrap_or(1).max(1);
            let version_nonce = row["version_nonce"].as_i64().unwrap_or(0);
            let index = row["index"].as_str();
            let is_deleted = i64::from(row["is_deleted"].as_bool().unwrap_or(false));
            let data = row["data"].to_string();
            let author_kind = row["author_kind"].as_str().unwrap_or("human");
            let author_id = row["author_id"].as_str().unwrap_or(local_user_id);
            let last_editor_kind = row["last_editor_kind"].as_str().unwrap_or(author_kind);
            let last_editor_id = row["last_editor_id"].as_str().unwrap_or(author_id);
            let last_human_edit_at = row["last_human_edit_at"].as_str();
            let derived_from = match &row["derived_from"] {
                Value::Null => None,
                v => Some(v.to_string()),
            };

            let existing: Option<(i64, i64, Option<String>, i64, String, String)> = conn
                .query_row(
                    "SELECT version, version_nonce, \"index\", is_deleted, data, author_kind
                       FROM whiteboard_elements
                      WHERE board_id = ?1 AND element_id = ?2",
                    params![board_id, element_id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
                .optional()?;

            match existing {
                None => {
                    if author_kind == last_editor_kind && author_id == last_editor_id {
                        let seq = advance_board_seq(conn, board_id)?;
                        conn.execute(
                            "INSERT INTO whiteboard_elements
                               (board_id, element_id, version, version_nonce, \"index\", is_deleted,
                                data, author_kind, author_id, last_editor_kind, last_editor_id,
                                last_human_edit_at, derived_from, seq)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                            params![
                                board_id,
                                element_id,
                                remote_ver,
                                version_nonce,
                                index,
                                is_deleted,
                                data,
                                author_kind,
                                author_id,
                                last_editor_kind,
                                last_editor_id,
                                last_human_edit_at,
                                derived_from,
                                seq
                            ],
                        )?;
                    } else {
                        let (init_ver, final_ver) = if remote_ver == 1 {
                            (1, 2)
                        } else {
                            (remote_ver - 1, remote_ver)
                        };
                        let seq1 = advance_board_seq(conn, board_id)?;
                        conn.execute(
                            "INSERT INTO whiteboard_elements
                               (board_id, element_id, version, version_nonce, \"index\", is_deleted,
                                data, author_kind, author_id, last_editor_kind, last_editor_id,
                                last_human_edit_at, derived_from, seq)
                             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?7, ?8, ?9, ?10, ?11)",
                            params![
                                board_id,
                                element_id,
                                init_ver,
                                version_nonce,
                                index,
                                data,
                                author_kind,
                                author_id,
                                if author_kind == "human" {
                                    last_human_edit_at
                                } else {
                                    None
                                },
                                derived_from,
                                seq1
                            ],
                        )?;
                        let seq2 = advance_board_seq(conn, board_id)?;
                        conn.execute(
                            "UPDATE whiteboard_elements
                                SET version = ?3, version_nonce = ?4, \"index\" = ?5,
                                    is_deleted = ?6, data = ?7, last_editor_kind = ?8,
                                    last_editor_id = ?9, last_human_edit_at = ?10,
                                    derived_from = ?11, seq = ?12
                              WHERE board_id = ?1 AND element_id = ?2",
                            params![
                                board_id,
                                element_id,
                                final_ver,
                                version_nonce,
                                index,
                                is_deleted,
                                data,
                                last_editor_kind,
                                last_editor_id,
                                last_human_edit_at,
                                derived_from,
                                seq2
                            ],
                        )?;
                    }
                    changed_boards.insert(board_id.to_owned());
                }
                Some((local_ver, local_nonce, local_idx, local_del, local_data, local_author_kind)) => {
                    let same = local_data == data
                        && local_del == is_deleted
                        && local_idx.as_deref() == index
                        && local_nonce == version_nonce;
                    if same {
                        continue;
                    }
                    // Respect DB guard: agents cannot overwrite human-created elements.
                    if last_editor_kind == "agent" && local_author_kind == "human" {
                        continue;
                    }
                    let next_ver = local_ver.max(remote_ver) + 1;
                    let seq = advance_board_seq(conn, board_id)?;
                    conn.execute(
                        "UPDATE whiteboard_elements
                            SET version = ?3,
                                version_nonce = ?4,
                                \"index\" = ?5,
                                is_deleted = ?6,
                                data = ?7,
                                last_editor_kind = ?8,
                                last_editor_id = ?9,
                                last_human_edit_at = ?10,
                                derived_from = ?11,
                                seq = ?12
                          WHERE board_id = ?1 AND element_id = ?2",
                        params![
                            board_id,
                            element_id,
                            next_ver,
                            version_nonce,
                            index,
                            is_deleted,
                            data,
                            last_editor_kind,
                            last_editor_id,
                            last_human_edit_at,
                            derived_from,
                            seq
                        ],
                    )?;
                    changed_boards.insert(board_id.to_owned());
                }
            }
        }

        // 3. Identify missing whiteboard_files blobs to fetch via HTTP
        for (_, row) in &files {
            let (Some(board_id), Some(sha256)) =
                (row["board_id"].as_str(), row["sha256"].as_str())
            else {
                continue;
            };
            let has_blob: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM whiteboard_files WHERE board_id = ?1 AND sha256 = ?2)",
                params![board_id, sha256],
                |r| r.get(0),
            )?;
            if !has_blob {
                missing_blobs.push(MissingBlob {
                    board_id: board_id.to_owned(),
                    sha256: sha256.to_owned(),
                    mime: row["mime"].as_str().unwrap_or("image/png").to_owned(),
                    author_kind: row["author_kind"].as_str().unwrap_or("human").to_owned(),
                    created_by: row["created_by"]
                        .as_str()
                        .unwrap_or(local_user_id)
                        .to_owned(),
                    created_at: row["created_at"]
                        .as_str()
                        .unwrap_or("2026-01-01T00:00:00.000Z")
                        .to_owned(),
                });
            }
        }

        // 4. Identify unseen graph contributions (replayed deterministically before archiving)
        for (cid, row) in &contributions {
            let seen: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM graph_contributions WHERE project_id = ?1 AND id = ?2)",
                params![project_id, cid],
                |r| r.get(0),
            )?;
            if !seen {
                let actor_id = row["actor_id"]
                    .as_str()
                    .unwrap_or(local_user_id)
                    .to_owned();
                let recorded_at = row["recorded_at"].as_str().unwrap_or("").to_owned();
                unseen_contribs.push((recorded_at, cid.clone(), actor_id, row["payload"].clone()));
            }
        }

        // 5. Graph public marks
        for (node_id, row) in &public_marks {
            let is_public = row["is_public"].as_bool().unwrap_or(false);
            if is_public {
                let set_by_kind = row["set_by_kind"].as_str().unwrap_or("human");
                let set_by = row["set_by"].as_str().unwrap_or(local_user_id);
                let set_at = row["set_at"]
                    .as_str()
                    .unwrap_or("2026-01-01T00:00:00.000Z");
                conn.execute(
                    "INSERT OR IGNORE INTO graph_node_public
                       (project_id, node_id, set_by_kind, set_by, set_at, graph_revision)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                    params![project_id, node_id, set_by_kind, set_by, set_at],
                )?;
            } else {
                conn.execute(
                    "DELETE FROM graph_node_public WHERE project_id = ?1 AND node_id = ?2",
                    params![project_id, node_id],
                )?;
            }
        }

        // 6. Journal entries (skip updates to locally archived entries)
        for (_, row) in &journal_rows {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let journal = row["journal"].as_str().unwrap_or("human");
            let author_kind = row["author_kind"].as_str().unwrap_or("human");
            let author_id = row["author_id"].as_str().unwrap_or(local_user_id);
            let kind = row["kind"].as_str().unwrap_or("note");
            let title = row["title"].as_str().unwrap_or("Untitled");
            let body_md = row["body_md"].as_str().unwrap_or("");
            let tags = match &row["tags"] {
                Value::Array(_) => row["tags"].to_string(),
                _ => "[]".to_owned(),
            };
            let done_at = row["done_at"].as_str();
            let j_archived_at = row["archived_at"].as_str();
            let created_at = row["created_at"]
                .as_str()
                .unwrap_or("2026-01-01T00:00:00.000Z");
            let updated_at = row["updated_at"].as_str().unwrap_or(created_at);

            let existing_archived: Option<Option<String>> = conn
                .query_row(
                    "SELECT archived_at FROM journal_entries WHERE id = ?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;

            match existing_archived {
                None => {
                    conn.execute(
                        "INSERT INTO journal_entries
                           (id, project_id, journal, author_kind, author_id, kind, title, body_md,
                            tags, done_at, archived_at, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                        params![
                            id,
                            project_id,
                            journal,
                            author_kind,
                            author_id,
                            kind,
                            title,
                            body_md,
                            tags,
                            done_at,
                            j_archived_at,
                            created_at,
                            updated_at
                        ],
                    )?;
                }
                Some(Some(_)) => {
                    // Locally archived: journal_entries_guard_update forbids any mutation.
                    continue;
                }
                Some(None) => {
                    conn.execute(
                        "UPDATE journal_entries
                            SET title = ?2, body_md = ?3, tags = ?4, done_at = ?5,
                                archived_at = ?6, updated_at = ?7
                          WHERE id = ?1",
                        params![id, title, body_md, tags, done_at, j_archived_at, updated_at],
                    )?;
                }
            }
        }

        Ok(())
    })?;

    // Replay unseen remote graph contributions in deterministic order BEFORE applying archived_at.
    if !unseen_contribs.is_empty() {
        unseen_contribs.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        let scopes = vec![
            "graph:read".to_owned(),
            "graph:contribute".to_owned(),
            "graph:context".to_owned(),
        ];
        for (_recorded_at, _cid, actor_id, payload) in unseen_contribs {
            let contributor = Contributor {
                project_id: &project_id,
                actor_id: &actor_id,
                scopes: &scopes,
                can_publish: true,
            };
            let _ = submit_contribution(
                db,
                SystemClock.now(),
                &SystemIdGen as &dyn IdGen,
                &contributor,
                &payload,
            );
        }
    }

    // Apply project archived state AFTER contribution replay so archived_guard does not drop them.
    if let (Some(at), Some(vis)) = (archived_at.as_deref(), archived_visibility.as_deref()) {
        db.write(|conn| -> Result<(), SyncError> {
            conn.execute(
                "UPDATE projects SET archived_at = ?2, archived_visibility = ?3 WHERE id = ?1 AND archived_at IS NULL",
                params![project_id, at, vis],
            )?;
            Ok(())
        })?;
    }

    Ok(ProjectionOutcome {
        project_id,
        changed_boards: changed_boards.into_iter().collect(),
        missing_blobs,
    })
}
