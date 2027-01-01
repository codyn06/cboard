//! Bidirectional mapping between local SQLite project rows and a per-project `LoroDoc`.
//!
//! Root Loro maps:
//! - `project`: `{ id, title, visibility, archived_at, archived_visibility }`
//! - `boards`: keyed by `board_id` -> JSON metadata
//! - `board_elements`: keyed by `{board_id}/{element_id}` -> JSON element row
//! - `board_files`: keyed by `{board_id}/{sha256}` -> JSON metadata (bytes sync via blob HTTP)
//! - `graph_contributions`: keyed by `contribution_id` -> JSON contribution row
//! - `graph_nodes`: keyed by `{id}/{contribution_id}` -> JSON node revision row (exact UUIDs preserved;
//!   local monotonic `revision = head + 1` assigned on SQLite projection so offline concurrent edits
//!   to the same node never overwrite each other in Loro or collide on `(project_id, id, revision)`)
//! - `graph_edges`: keyed by `{id}/{contribution_id}` -> JSON edge revision row
//! - `graph_node_provenance`: keyed by `{id}/{contribution_id}/{ordinal}` -> JSON locator
//! - `graph_edge_provenance`: keyed by `{id}/{contribution_id}/{ordinal}` -> JSON locator
//! - `graph_identities`: keyed by `{namespace}/{client_key}` -> JSON `{ id, namespace, client_key }`
//! - `graph_public`: keyed by `node_id` -> JSON `{ is_public, set_by_kind, set_by, set_at }`
//! - `journal`: keyed by `entry_id` -> JSON journal row

use crate::SyncError;
use cboard_storage::Db;
use loro::{LoroDoc, LoroMap, LoroValue};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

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
    /// Deferred `(archived_at, archived_visibility)` applied after `fetch_missing_blobs`
    /// so `whiteboard_files_archived_guard` does not reject blobs belonging to archived projects.
    pub pending_archive: Option<(String, String)>,
}

/// Applies a deferred project archive after blob downloads complete.
/// Preserves the local project's `visibility` as `archived_visibility`; visibility is never taken
/// from remote sync.
pub fn apply_pending_archive(db: &Db, outcome: &ProjectionOutcome) -> Result<(), SyncError> {
    if let Some((at, _)) = &outcome.pending_archive {
        db.write(|conn| -> Result<(), SyncError> {
            conn.execute(
                "UPDATE projects SET archived_at = ?2, archived_visibility = visibility WHERE id = ?1 AND archived_at IS NULL",
                params![outcome.project_id, at],
            )?;
            Ok(())
        })?;
    }
    Ok(())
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

/// When every human board in `boards` is marked archived (e.g. concurrent offline archives on two
/// peers), returns the lexicographically lowest human board id so every peer deterministically
/// keeps that board active and satisfies SQLite's `whiteboards_keep_human` trigger.
fn kept_human_board_id(boards: &[(String, Value)]) -> Option<String> {
    let mut human_boards: Vec<(&str, bool)> = boards
        .iter()
        .filter_map(|(_, v)| {
            let id = v["id"].as_str()?;
            let surface = v["surface"].as_str().unwrap_or("human");
            if surface == "human" {
                Some((id, v["archived"].as_bool().unwrap_or(false)))
            } else {
                None
            }
        })
        .collect();
    if !human_boards.is_empty() && human_boards.iter().all(|(_, arch)| *arch) {
        human_boards.sort_by_key(|(id, _)| *id);
        Some(human_boards[0].0.to_owned())
    } else {
        None
    }
}

/// Captures the current SQLite state of `project_id` into `doc`. Only writes keys whose serialized
/// values changed, so repeated calls produce zero duplicate Loro operations.
pub fn capture_project_into_doc(
    conn: &Connection,
    project_id: &str,
    doc: &LoroDoc,
) -> Result<bool, SyncError> {
    let mut dirty = false;

    // 1. Project metadata (visibility is local-only and never synced)
    let proj: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT title, archived_at FROM projects WHERE id = ?1",
            [project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((title, archived_at)) = proj else {
        return Err(SyncError::NotFound(format!("project {project_id}")));
    };
    let proj_map = doc.get_map("project");
    dirty |= map_set_if_changed(&proj_map, "id", project_id)?;
    dirty |= map_set_if_changed(&proj_map, "title", &title)?;
    dirty |= map_set_if_changed(
        &proj_map,
        "archived_at",
        archived_at.as_deref().unwrap_or(""),
    )?;

    // 2. Whiteboards
    let boards_map = doc.get_map("boards");
    let kept_human = kept_human_board_id(&map_entries(&boards_map));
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
            let make_encoded = |arch: bool| {
                json!({
                    "id": id,
                    "surface": surface,
                    "name": name,
                    "archived": arch,
                    "created_by": created_by,
                    "created_by_kind": created_by_kind,
                    "source_board_ids": src_val,
                    "created_at": created_at,
                })
                .to_string()
            };
            let encoded = make_encoded(archived);
            // If `id` is the deterministically kept human board (archived=true in the merged doc
            // but kept active in SQLite to satisfy `whiteboards_keep_human`) and no other field
            // changed locally, do not emit a spurious LWW write that could overwrite a peer's edit.
            if !archived
                && kept_human.as_deref() == Some(id.as_str())
                && map_get_str(&boards_map, &id).as_deref() == Some(make_encoded(true).as_str())
            {
                continue;
            }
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

    // 5. Graph contributions, nodes, edges, provenance, identities (exact UUIDs preserved;
    //    nodes/edges keyed by `{id}/{contribution_id}` so offline edits to the same node coexist).
    let contrib_map = doc.get_map("graph_contributions");
    {
        let mut stmt = conn.prepare(
            "SELECT id, actor_id, digest, receipt, applied_by, created_at
               FROM graph_contributions
              WHERE project_id = ?1
              ORDER BY graph_revision, id",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (id, actor_id, digest, receipt_str, applied_by, created_at) = row?;
            let receipt: Value = serde_json::from_str(&receipt_str).unwrap_or_else(|_| json!({}));
            let encoded = json!({
                "id": id,
                "actor_id": actor_id,
                "digest": digest,
                "receipt": receipt,
                "applied_by": applied_by,
                "created_at": created_at,
            })
            .to_string();
            dirty |= map_set_if_changed(&contrib_map, &id, &encoded)?;
        }
    }

    let nodes_map = doc.get_map("graph_nodes");
    {
        let mut stmt = conn.prepare(
            "SELECT id, type, title, body, aliases, status, namespace, client_key,
                    properties, derivation, lifecycle, reason, merged_into,
                    created_by, contribution_id, created_at
               FROM graph_nodes
              WHERE project_id = ?1
              ORDER BY graph_revision, id, revision",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
                r.get::<_, String>(13)?,
                r.get::<_, String>(14)?,
                r.get::<_, String>(15)?,
            ))
        })?;
        for row in rows {
            let (
                id,
                ty,
                title,
                body,
                aliases_str,
                status,
                namespace,
                client_key,
                props_str,
                derivation,
                lifecycle,
                reason,
                merged_into,
                created_by,
                contribution_id,
                created_at,
            ) = row?;
            let aliases: Value = serde_json::from_str(&aliases_str).unwrap_or_else(|_| json!([]));
            let properties: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
            let key = format!("{id}/{contribution_id}");
            let encoded = json!({
                "id": id,
                "type": ty,
                "title": title,
                "body": body,
                "aliases": aliases,
                "status": status,
                "namespace": namespace,
                "client_key": client_key,
                "properties": properties,
                "derivation": derivation,
                "lifecycle": lifecycle,
                "reason": reason,
                "merged_into": merged_into,
                "created_by": created_by,
                "contribution_id": contribution_id,
                "created_at": created_at,
            })
            .to_string();
            dirty |= map_set_if_changed(&nodes_map, &key, &encoded)?;
        }
    }

    let node_prov_map = doc.get_map("graph_node_provenance");
    {
        let mut stmt = conn.prepare(
            "SELECT p.id, n.contribution_id, p.ordinal, p.locator
               FROM graph_node_provenance p
               JOIN graph_nodes n
                 ON n.project_id = p.project_id AND n.id = p.id AND n.revision = p.revision
              WHERE p.project_id = ?1
              ORDER BY p.id, p.revision, p.ordinal",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, contribution_id, ordinal, locator_str) = row?;
            let locator: Value = serde_json::from_str(&locator_str).unwrap_or_else(|_| json!({}));
            let key = format!("{id}/{contribution_id}/{ordinal}");
            let encoded = json!({
                "id": id,
                "contribution_id": contribution_id,
                "ordinal": ordinal,
                "locator": locator,
            })
            .to_string();
            dirty |= map_set_if_changed(&node_prov_map, &key, &encoded)?;
        }
    }

    let edges_map = doc.get_map("graph_edges");
    {
        let mut stmt = conn.prepare(
            "SELECT id, type, from_id, to_id, properties, derivation, lifecycle,
                    reason, created_by, contribution_id, created_at
               FROM graph_edges
              WHERE project_id = ?1
              ORDER BY graph_revision, id, revision",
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
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
            ))
        })?;
        for row in rows {
            let (
                id,
                ty,
                from_id,
                to_id,
                props_str,
                derivation,
                lifecycle,
                reason,
                created_by,
                contribution_id,
                created_at,
            ) = row?;
            let properties: Value = serde_json::from_str(&props_str).unwrap_or_else(|_| json!({}));
            let key = format!("{id}/{contribution_id}");
            let encoded = json!({
                "id": id,
                "type": ty,
                "from_id": from_id,
                "to_id": to_id,
                "properties": properties,
                "derivation": derivation,
                "lifecycle": lifecycle,
                "reason": reason,
                "created_by": created_by,
                "contribution_id": contribution_id,
                "created_at": created_at,
            })
            .to_string();
            dirty |= map_set_if_changed(&edges_map, &key, &encoded)?;
        }
    }

    let edge_prov_map = doc.get_map("graph_edge_provenance");
    {
        let mut stmt = conn.prepare(
            "SELECT p.id, e.contribution_id, p.ordinal, p.locator
               FROM graph_edge_provenance p
               JOIN graph_edges e
                 ON e.project_id = p.project_id AND e.id = p.id AND e.revision = p.revision
              WHERE p.project_id = ?1
              ORDER BY p.id, p.revision, p.ordinal",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, contribution_id, ordinal, locator_str) = row?;
            let locator: Value = serde_json::from_str(&locator_str).unwrap_or_else(|_| json!({}));
            let key = format!("{id}/{contribution_id}/{ordinal}");
            let encoded = json!({
                "id": id,
                "contribution_id": contribution_id,
                "ordinal": ordinal,
                "locator": locator,
            })
            .to_string();
            dirty |= map_set_if_changed(&edge_prov_map, &key, &encoded)?;
        }
    }

    let ident_map = doc.get_map("graph_identities");
    {
        let mut stmt = conn.prepare(
            "SELECT id, namespace, client_key FROM graph_identities WHERE project_id = ?1",
        )?;
        let rows = stmt.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, namespace, client_key) = row?;
            let key = format!("{namespace}/{client_key}");
            let encoded = json!({
                "id": id,
                "namespace": namespace,
                "client_key": client_key,
            })
            .to_string();
            dirty |= map_set_if_changed(&ident_map, &key, &encoded)?;
        }
    }

    // 6. Graph public marks (tombstone keys removed locally so unmarks sync cleanly)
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

    // 7. Journal entries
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

fn advance_graph_seq(conn: &Connection, project_id: &str) -> Result<i64, SyncError> {
    let cur: Option<i64> = conn
        .query_row(
            "SELECT revision FROM graph_sequences WHERE project_id = ?1",
            [project_id],
            |r| r.get(0),
        )
        .optional()?;
    match cur {
        None => {
            conn.execute(
                "INSERT INTO graph_sequences(project_id, revision) VALUES (?1, 1)",
                [project_id],
            )?;
            Ok(1)
        }
        Some(_) => Ok(conn.query_row(
            "UPDATE graph_sequences SET revision = revision + 1 WHERE project_id = ?1 RETURNING revision",
            [project_id],
            |r| r.get(0),
        )?),
    }
}

/// Extracts `project.id` from a loaded sync `LoroDoc`.
pub fn doc_project_id(doc: &LoroDoc) -> Result<String, SyncError> {
    let proj_map = doc.get_map("project");
    map_get_str(&proj_map, "id")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SyncError::Protocol("sync doc missing project.id".into()))
}

/// Projects the converged state of `doc` back into local SQLite idempotently while respecting
/// every SQLite trigger (monotonic `whiteboard_seq` / `version`, immutable element author,
/// append-only graph tables with exact preserved UUIDs and local monotonic `head + 1` revisions,
/// FTS5 triggers, and frozen archived journal entries).
pub fn project_doc_to_sqlite(
    db: &Db,
    doc: &LoroDoc,
    local_user_id: &str,
) -> Result<ProjectionOutcome, SyncError> {
    db.write(|conn| project_doc_in_conn(conn, doc, None, local_user_id))
}

/// Projects `doc` into SQLite while enforcing that the document and every projected row belong to
/// `expected_project_id`.
pub fn project_doc_to_sqlite_for_project(
    db: &Db,
    doc: &LoroDoc,
    expected_project_id: &str,
    local_user_id: &str,
) -> Result<ProjectionOutcome, SyncError> {
    db.write(|conn| project_doc_in_conn(conn, doc, Some(expected_project_id), local_user_id))
}

/// Projects `doc` into an already-open writer transaction, confining every row to
/// `expected_project_id` (when provided) and ignoring any remote `visibility` values.
pub(crate) fn project_doc_in_conn(
    conn: &Connection,
    doc: &LoroDoc,
    expected_project_id: Option<&str>,
    local_user_id: &str,
) -> Result<ProjectionOutcome, SyncError> {
    let proj_map = doc.get_map("project");
    let project_id = doc_project_id(doc)?.to_ascii_lowercase();
    if let Some(expected) = expected_project_id {
        if project_id != expected.to_ascii_lowercase() {
            return Err(SyncError::Protocol(format!(
                "sync doc project.id {project_id} does not match linked project {expected}"
            )));
        }
    }
    let title = map_get_str(&proj_map, "title").unwrap_or_else(|| "Synced Project".into());
    let archived_at = map_get_str(&proj_map, "archived_at").filter(|s| !s.is_empty());

    let mut boards = map_entries(&doc.get_map("boards"));
    let kept_human = kept_human_board_id(&boards);
    let effective_archived = |v: &Value| -> bool {
        let raw = v["archived"].as_bool().unwrap_or(false);
        if raw && v["id"].as_str() == kept_human.as_deref() {
            false
        } else {
            raw
        }
    };
    // Human boards before AI boards, and active (non-archived) boards before archived ones so
    // `whiteboards_keep_human` never aborts when replacing an archived human board.
    boards.sort_by(|(_, a), (_, b)| {
        let ka = (
            usize::from(a["surface"].as_str() == Some("ai")),
            usize::from(effective_archived(a)),
            a["id"].as_str().unwrap_or(""),
        );
        let kb = (
            usize::from(b["surface"].as_str() == Some("ai")),
            usize::from(effective_archived(b)),
            b["id"].as_str().unwrap_or(""),
        );
        ka.cmp(&kb)
    });
    let elements = map_entries(&doc.get_map("board_elements"));
    let files = map_entries(&doc.get_map("board_files"));

    let mut contributions = map_entries(&doc.get_map("graph_contributions"));
    contributions.sort_by(|a, b| {
        let ta = a.1["created_at"].as_str().unwrap_or("");
        let tb = b.1["created_at"].as_str().unwrap_or("");
        (ta, a.0.as_str()).cmp(&(tb, b.0.as_str()))
    });
    let mut graph_nodes = map_entries(&doc.get_map("graph_nodes"));
    graph_nodes.sort_by(|a, b| {
        let ta = a.1["created_at"].as_str().unwrap_or("");
        let tb = b.1["created_at"].as_str().unwrap_or("");
        let ca = a.1["contribution_id"].as_str().unwrap_or("");
        let cb = b.1["contribution_id"].as_str().unwrap_or("");
        (ta, ca, a.0.as_str()).cmp(&(tb, cb, b.0.as_str()))
    });
    let mut graph_edges = map_entries(&doc.get_map("graph_edges"));
    graph_edges.sort_by(|a, b| {
        let ta = a.1["created_at"].as_str().unwrap_or("");
        let tb = b.1["created_at"].as_str().unwrap_or("");
        let ca = a.1["contribution_id"].as_str().unwrap_or("");
        let cb = b.1["contribution_id"].as_str().unwrap_or("");
        (ta, ca, a.0.as_str()).cmp(&(tb, cb, b.0.as_str()))
    });

    let mut node_provs_by_key: HashMap<(String, String), Vec<(i64, String)>> = HashMap::new();
    for (_, row) in map_entries(&doc.get_map("graph_node_provenance")) {
        if let (Some(id), Some(cid), Some(ord)) = (
            row["id"].as_str(),
            row["contribution_id"].as_str(),
            row["ordinal"].as_i64(),
        ) {
            node_provs_by_key
                .entry((id.to_owned(), cid.to_owned()))
                .or_default()
                .push((ord, row["locator"].to_string()));
        }
    }
    let mut edge_provs_by_key: HashMap<(String, String), Vec<(i64, String)>> = HashMap::new();
    for (_, row) in map_entries(&doc.get_map("graph_edge_provenance")) {
        if let (Some(id), Some(cid), Some(ord)) = (
            row["id"].as_str(),
            row["contribution_id"].as_str(),
            row["ordinal"].as_i64(),
        ) {
            edge_provs_by_key
                .entry((id.to_owned(), cid.to_owned()))
                .or_default()
                .push((ord, row["locator"].to_string()));
        }
    }
    let identities = map_entries(&doc.get_map("graph_identities"));
    let public_marks = map_entries(&doc.get_map("graph_public"));
    let journal_rows = map_entries(&doc.get_map("journal"));

    let mut changed_boards = BTreeSet::new();
    let mut missing_blobs = Vec::new();
    let mut verified_project_boards = BTreeSet::new();

    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1)",
        [&project_id],
        |r| r.get(0),
    )?;
    if !exists {
        conn.execute(
            "INSERT INTO projects(id, title, visibility, owner_id, archived_at, archived_visibility)
             VALUES (?1, ?2, 'private', ?3, NULL, NULL)",
            params![project_id, title, local_user_id],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO project_members(project_id, user_id, role, removed_at)
             VALUES (?1, ?2, 'owner', NULL)",
            params![project_id, local_user_id],
        )?;
    } else {
        conn.execute(
            "UPDATE projects SET title = ?2 WHERE id = ?1",
            params![project_id, title],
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
            let pending_archive = archived_at.map(|at| (at, "private".to_owned()));
            return Ok(ProjectionOutcome {
                project_id,
                changed_boards: Vec::new(),
                missing_blobs: Vec::new(),
                pending_archive,
            });
        }
    }

    // 1. Whiteboards (human before AI, active before archived)
    for (_, row) in &boards {
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        let surface = row["surface"].as_str().unwrap_or("human");
        let name = row["name"].as_str().unwrap_or("Board");
        let archived = i64::from(effective_archived(row));
        let created_by = row["created_by"].as_str().unwrap_or(local_user_id);
        let created_by_kind = row["created_by_kind"].as_str().unwrap_or("system");
        let src_ids = match &row["source_board_ids"] {
            Value::Array(_) => Some(row["source_board_ids"].to_string()),
            _ => None,
        };
        let created_at = row["created_at"]
            .as_str()
            .unwrap_or("2026-01-01T00:00:00.000Z");

        let owner_project: Option<String> = conn
            .query_row(
                "SELECT project_id FROM whiteboards WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        match owner_project {
            Some(ref owner) if owner != &project_id => {
                return Err(SyncError::Protocol(format!(
                    "board {id} belongs to another project"
                )));
            }
            None => {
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
            }
            Some(_) => {
                let updated = conn.execute(
                    "UPDATE whiteboards SET name = ?2, archived = ?3, source_board_ids = ?4
                      WHERE id = ?1 AND project_id = ?5
                        AND (name <> ?2 OR archived <> ?3 OR coalesce(source_board_ids, '') <> coalesce(?4, ''))",
                    params![id, name, archived, src_ids, project_id],
                )?;
                if updated > 0 {
                    changed_boards.insert(id.to_owned());
                }
            }
        }
        verified_project_boards.insert(id.to_owned());
    }

    let ensure_board_in_project = |conn: &Connection,
                                   verified: &mut BTreeSet<String>,
                                   board_id: &str|
     -> Result<(), SyncError> {
        if verified.contains(board_id) {
            return Ok(());
        }
        let owner: Option<String> = conn
            .query_row(
                "SELECT project_id FROM whiteboards WHERE id = ?1",
                [board_id],
                |r| r.get(0),
            )
            .optional()?;
        match owner {
            Some(ref p) if p == &project_id => {
                verified.insert(board_id.to_owned());
                Ok(())
            }
            Some(_) => Err(SyncError::Protocol(format!(
                "board {board_id} belongs to another project"
            ))),
            None => Err(SyncError::Protocol(format!(
                "board {board_id} does not exist in project {project_id}"
            ))),
        }
    };

    // 2. Whiteboard elements (use remote_ver.max(local_ver + 1) to avoid version ping-pong)
    for (_, row) in &elements {
        let (Some(board_id), Some(element_id)) =
            (row["board_id"].as_str(), row["element_id"].as_str())
        else {
            continue;
        };
        ensure_board_in_project(conn, &mut verified_project_boards, board_id)?;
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
                if last_editor_kind == "agent" && local_author_kind == "human" {
                    continue;
                }
                let next_ver = remote_ver.max(local_ver + 1);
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
        let (Some(board_id), Some(sha256)) = (row["board_id"].as_str(), row["sha256"].as_str())
        else {
            continue;
        };
        ensure_board_in_project(conn, &mut verified_project_boards, board_id)?;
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

    // 4. Graph contributions (allocate local monotonic graph_revision per unseen contribution)
    let mut contrib_graph_rev: HashMap<String, i64> = HashMap::new();
    for (cid, row) in &contributions {
        let existing_rev: Option<i64> = conn
            .query_row(
                "SELECT graph_revision FROM graph_contributions WHERE project_id = ?1 AND id = ?2",
                params![project_id, cid],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(rev) = existing_rev {
            contrib_graph_rev.insert(cid.clone(), rev);
            continue;
        }
        let local_rev = advance_graph_seq(conn, &project_id)?;
        let actor_id = row["actor_id"].as_str().unwrap_or(local_user_id);
        let digest = row["digest"].as_str().unwrap_or("");
        let receipt = row["receipt"].to_string();
        let applied_by = row["applied_by"].as_str().unwrap_or("Reviewer");
        let created_at = row["created_at"]
            .as_str()
            .unwrap_or("2026-01-01T00:00:00.000Z");
        conn.execute(
                "INSERT INTO graph_contributions
                   (project_id, id, actor_id, digest, receipt, graph_revision, applied_by, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    project_id,
                    cid,
                    actor_id,
                    digest,
                    receipt,
                    local_rev,
                    applied_by,
                    created_at
                ],
            )?;
        contrib_graph_rev.insert(cid.clone(), local_rev);
    }

    // 5. Graph nodes (exact UUIDs preserved; assign local monotonic `head + 1` revision;
    //    enforce deterministic canonical head by `(created_at, contribution_id)` when offline
    //    revisions arrive out of order).
    let insert_node_rev = |conn: &Connection,
                           id: &str,
                           cid: &str,
                           row: &Value,
                           local_graph_rev: i64|
     -> Result<(), SyncError> {
        let cur_rev: Option<i64> = conn
            .query_row(
                "SELECT revision FROM graph_node_heads WHERE project_id = ?1 AND id = ?2",
                params![project_id, id],
                |r| r.get(0),
            )
            .optional()?;
        let next_rev = match cur_rev {
            None => {
                conn.execute(
                    "INSERT INTO graph_node_heads(project_id, id, revision) VALUES (?1, ?2, 1)",
                    params![project_id, id],
                )?;
                1
            }
            Some(r) => {
                let nr = r + 1;
                conn.execute(
                    "UPDATE graph_node_heads SET revision = ?3 WHERE project_id = ?1 AND id = ?2",
                    params![project_id, id, nr],
                )?;
                nr
            }
        };
        let ty = row["type"].as_str().unwrap_or("claim");
        let title = row["title"].as_str().unwrap_or("");
        let body = row["body"].as_str().unwrap_or("");
        let aliases = match &row["aliases"] {
            Value::Array(_) => row["aliases"].to_string(),
            _ => "[]".to_owned(),
        };
        let status = row["status"].as_str();
        let namespace = row["namespace"].as_str().unwrap_or("default");
        let client_key = row["client_key"].as_str();
        let properties = match &row["properties"] {
            Value::Object(_) => row["properties"].to_string(),
            _ => "{}".to_owned(),
        };
        let derivation = row["derivation"].as_str().unwrap_or("extracted");
        let lifecycle = row["lifecycle"].as_str().unwrap_or("active");
        let reason = row["reason"].as_str();
        let merged_into = row["merged_into"].as_str();
        let created_by = row["created_by"].as_str().unwrap_or(local_user_id);
        let created_at = row["created_at"]
            .as_str()
            .unwrap_or("2026-01-01T00:00:00.000Z");

        conn.execute(
                "INSERT INTO graph_nodes
                   (project_id, id, revision, type, title, body, aliases, status, namespace,
                    client_key, properties, derivation, lifecycle, reason, merged_into,
                    created_by, contribution_id, graph_revision, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                params![
                    project_id,
                    id,
                    next_rev,
                    ty,
                    title,
                    body,
                    aliases,
                    status,
                    namespace,
                    client_key,
                    properties,
                    derivation,
                    lifecycle,
                    reason,
                    merged_into,
                    created_by,
                    cid,
                    local_graph_rev,
                    created_at
                ],
            )?;
        if let Some(provs) = node_provs_by_key.get(&(id.to_owned(), cid.to_owned())) {
            for (ord, locator) in provs {
                conn.execute(
                    "INSERT OR IGNORE INTO graph_node_provenance
                           (project_id, id, revision, ordinal, locator)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![project_id, id, next_rev, ord, locator],
                )?;
            }
        }
        Ok(())
    };

    let mut canonical_node: HashMap<&str, (&str, &Value)> = HashMap::new();
    for (_, row) in &graph_nodes {
        let (Some(id), Some(cid)) = (row["id"].as_str(), row["contribution_id"].as_str()) else {
            continue;
        };
        // `graph_nodes` is sorted ascending by `(created_at, contribution_id, key)`, so the
        // last entry per `id` is the deterministic canonical winner across all peers.
        canonical_node.insert(id, (cid, row));
        let already: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM graph_nodes WHERE project_id = ?1 AND id = ?2 AND contribution_id = ?3)",
                params![project_id, id, cid],
                |r| r.get(0),
            )?;
        if already {
            continue;
        }
        let Some(&local_graph_rev) = contrib_graph_rev.get(cid) else {
            continue;
        };
        insert_node_rev(conn, id, cid, row, local_graph_rev)?;
    }
    for (id, (winner_cid, winner_row)) in canonical_node {
        let head_cid: Option<String> = conn
            .query_row(
                "SELECT n.contribution_id
                       FROM graph_node_heads h
                       JOIN graph_nodes n
                         ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
                      WHERE h.project_id = ?1 AND h.id = ?2",
                params![project_id, id],
                |r| r.get(0),
            )
            .optional()?;
        if head_cid.as_deref() != Some(winner_cid) {
            if let Some(&local_graph_rev) = contrib_graph_rev.get(winner_cid) {
                insert_node_rev(conn, id, winner_cid, winner_row, local_graph_rev)?;
            }
        }
    }

    // 6. Graph edges (exact UUIDs preserved; deterministic canonical head by `(created_at, contribution_id)`)
    let insert_edge_rev = |conn: &Connection,
                           id: &str,
                           cid: &str,
                           from_id: &str,
                           to_id: &str,
                           row: &Value,
                           local_graph_rev: i64|
     -> Result<(), SyncError> {
        let cur_rev: Option<i64> = conn
            .query_row(
                "SELECT revision FROM graph_edge_heads WHERE project_id = ?1 AND id = ?2",
                params![project_id, id],
                |r| r.get(0),
            )
            .optional()?;
        let next_rev = match cur_rev {
            None => {
                conn.execute(
                    "INSERT INTO graph_edge_heads(project_id, id, revision) VALUES (?1, ?2, 1)",
                    params![project_id, id],
                )?;
                1
            }
            Some(r) => {
                let nr = r + 1;
                conn.execute(
                    "UPDATE graph_edge_heads SET revision = ?3 WHERE project_id = ?1 AND id = ?2",
                    params![project_id, id, nr],
                )?;
                nr
            }
        };
        let ty = row["type"].as_str().unwrap_or("mentions");
        let properties = match &row["properties"] {
            Value::Object(_) => row["properties"].to_string(),
            _ => "{}".to_owned(),
        };
        let derivation = row["derivation"].as_str().unwrap_or("extracted");
        let lifecycle = row["lifecycle"].as_str().unwrap_or("active");
        let reason = row["reason"].as_str();
        let created_by = row["created_by"].as_str().unwrap_or(local_user_id);
        let created_at = row["created_at"]
            .as_str()
            .unwrap_or("2026-01-01T00:00:00.000Z");

        conn.execute(
            "INSERT INTO graph_edges
                   (project_id, id, revision, type, from_id, to_id, properties, derivation,
                    lifecycle, reason, created_by, contribution_id, graph_revision, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                project_id,
                id,
                next_rev,
                ty,
                from_id,
                to_id,
                properties,
                derivation,
                lifecycle,
                reason,
                created_by,
                cid,
                local_graph_rev,
                created_at
            ],
        )?;
        if let Some(provs) = edge_provs_by_key.get(&(id.to_owned(), cid.to_owned())) {
            for (ord, locator) in provs {
                conn.execute(
                    "INSERT OR IGNORE INTO graph_edge_provenance
                           (project_id, id, revision, ordinal, locator)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![project_id, id, next_rev, ord, locator],
                )?;
            }
        }
        Ok(())
    };

    let mut canonical_edge: HashMap<&str, (&str, &str, &str, &Value)> = HashMap::new();
    for (_, row) in &graph_edges {
        let (Some(id), Some(cid), Some(from_id), Some(to_id)) = (
            row["id"].as_str(),
            row["contribution_id"].as_str(),
            row["from_id"].as_str(),
            row["to_id"].as_str(),
        ) else {
            continue;
        };
        canonical_edge.insert(id, (cid, from_id, to_id, row));
        let already: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM graph_edges WHERE project_id = ?1 AND id = ?2 AND contribution_id = ?3)",
                params![project_id, id, cid],
                |r| r.get(0),
            )?;
        if already {
            continue;
        }
        let Some(&local_graph_rev) = contrib_graph_rev.get(cid) else {
            continue;
        };
        insert_edge_rev(conn, id, cid, from_id, to_id, row, local_graph_rev)?;
    }
    for (id, (winner_cid, from_id, to_id, winner_row)) in canonical_edge {
        let head_cid: Option<String> = conn
            .query_row(
                "SELECT e.contribution_id
                       FROM graph_edge_heads h
                       JOIN graph_edges e
                         ON e.project_id = h.project_id AND e.id = h.id AND e.revision = h.revision
                      WHERE h.project_id = ?1 AND h.id = ?2",
                params![project_id, id],
                |r| r.get(0),
            )
            .optional()?;
        if head_cid.as_deref() != Some(winner_cid) {
            if let Some(&local_graph_rev) = contrib_graph_rev.get(winner_cid) {
                insert_edge_rev(
                    conn,
                    id,
                    winner_cid,
                    from_id,
                    to_id,
                    winner_row,
                    local_graph_rev,
                )?;
            }
        }
    }

    // 7. Graph identities
    for (_, row) in &identities {
        if let (Some(id), Some(ns), Some(ck)) = (
            row["id"].as_str(),
            row["namespace"].as_str(),
            row["client_key"].as_str(),
        ) {
            conn.execute(
                "INSERT OR IGNORE INTO graph_identities(project_id, id, namespace, client_key)
                     VALUES (?1, ?2, ?3, ?4)",
                params![project_id, id, ns, ck],
            )?;
        }
    }

    // 8. Graph public marks (advance graph_sequences on new marks so graph_changed_since sees them)
    for (node_id, row) in &public_marks {
        let is_public = row["is_public"].as_bool().unwrap_or(false);
        if is_public {
            let exists: bool = conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM graph_node_public WHERE project_id = ?1 AND node_id = ?2)",
                    params![project_id, node_id],
                    |r| r.get(0),
                )?;
            if !exists {
                let rev = advance_graph_seq(conn, &project_id)?;
                let set_by_kind = row["set_by_kind"].as_str().unwrap_or("human");
                let set_by = row["set_by"].as_str().unwrap_or(local_user_id);
                let set_at = row["set_at"].as_str().unwrap_or("2026-01-01T00:00:00.000Z");
                conn.execute(
                    "INSERT INTO graph_node_public
                           (project_id, node_id, set_by_kind, set_by, set_at, graph_revision)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![project_id, node_id, set_by_kind, set_by, set_at, rev],
                )?;
            }
        } else {
            conn.execute(
                "DELETE FROM graph_node_public WHERE project_id = ?1 AND node_id = ?2",
                params![project_id, node_id],
            )?;
        }
    }

    // 9. Journal entries (skip updates to locally archived entries)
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

        let existing_entry: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT project_id, archived_at FROM journal_entries WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        match existing_entry {
            Some((ref owner, _)) if owner != &project_id => {
                return Err(SyncError::Protocol(format!(
                    "journal entry {id} belongs to another project"
                )));
            }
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
            Some((_, Some(_))) => {
                // Locally archived: journal_entries_guard_update forbids any mutation.
                continue;
            }
            Some((_, None)) => {
                conn.execute(
                    "UPDATE journal_entries
                            SET title = ?2, body_md = ?3, tags = ?4, done_at = ?5,
                                archived_at = ?6, updated_at = ?7
                          WHERE id = ?1 AND project_id = ?8",
                    params![
                        id,
                        title,
                        body_md,
                        tags,
                        done_at,
                        j_archived_at,
                        updated_at,
                        project_id
                    ],
                )?;
            }
        }
    }

    let pending_archive = archived_at.map(|at| (at, "private".to_owned()));

    Ok(ProjectionOutcome {
        project_id,
        changed_boards: changed_boards.into_iter().collect(),
        missing_blobs,
        pending_archive,
    })
}
