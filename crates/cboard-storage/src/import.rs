//! Transactional, idempotent importer for JSON bundles produced by
//! `scripts/export-owned-projects.mjs`.
//!
//! Trigger compatibility:
//! - Archived projects are inserted unarchived first, then `UPDATE`d with `archived_at` and
//!   `archived_visibility` at the end of the transaction so `*_archived_guard*` triggers stay
//!   intact without DDL changes.
//! - Human whiteboards are inserted before AI whiteboards so `source_board_ids` references resolve.
//! - `whiteboard_elements` are re-sequenced contiguously `1..N` ordered by exported `seq`. When
//!   `last_editor` differs from `author`, the element is inserted as `author` first and then
//!   updated as `last_editor` (bumping `version = 1` -> `2` when needed to satisfy
//!   `NEW.version > OLD.version`). `whiteboard_elements_log_*` triggers populate
//!   `whiteboard_element_log` automatically.

use crate::{Db, DbError};
use base64::Engine;
use cboard_core::{error::DbCode, time::Timestamp};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TableCounts {
    pub imported: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub owner_id: String,
    pub remapped_owner: bool,
    pub tables: BTreeMap<&'static str, TableCounts>,
}

impl ImportReport {
    fn new(owner_id: String, remapped_owner: bool) -> Self {
        Self {
            owner_id,
            remapped_owner,
            tables: BTreeMap::new(),
        }
    }

    fn inc_imported(&mut self, table: &'static str) {
        self.tables.entry(table).or_default().imported += 1;
    }

    fn inc_skipped(&mut self, table: &'static str) {
        self.tables.entry(table).or_default().skipped += 1;
    }

    fn add_skipped(&mut self, table: &'static str, n: usize) {
        if n > 0 {
            self.tables.entry(table).or_default().skipped += n;
        }
    }
}

fn bad(msg: impl Into<String>) -> DbError {
    DbError::coded(DbCode::BadInput, msg)
}

fn req_str<'a>(obj: &'a Value, field: &str) -> Result<&'a str, DbError> {
    obj.get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| bad(format!("missing or invalid string field `{field}`")))
}

fn opt_str<'a>(obj: &'a Value, field: &str) -> Option<&'a str> {
    obj.get(field).and_then(Value::as_str)
}

fn req_i64(obj: &Value, field: &str) -> Result<i64, DbError> {
    obj.get(field)
        .and_then(Value::as_i64)
        .ok_or_else(|| bad(format!("missing or invalid integer field `{field}`")))
}

fn opt_bool_int(obj: &Value, field: &str) -> i64 {
    match obj.get(field) {
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => i64::from(n.as_i64().unwrap_or(0) != 0),
        _ => 0,
    }
}

fn norm_ts(raw: &str, field: &str) -> Result<String, DbError> {
    if let Ok(ts) = Timestamp::parse(raw) {
        return Ok(ts.to_string());
    }
    Timestamp::parse_lenient(raw)
        .map(|ts| ts.to_string())
        .ok_or_else(|| bad(format!("invalid timestamp in `{field}`: {raw}")))
}

fn opt_ts(obj: &Value, field: &str) -> Result<Option<String>, DbError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(norm_ts(s, field)?)),
        _ => Err(bad(format!("invalid timestamp field `{field}`"))),
    }
}

fn json_text(obj: &Value, field: &str, default_json: &str) -> Result<String, DbError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(default_json.to_owned()),
        Some(Value::String(s)) => {
            // Accept either pre-encoded JSON strings or raw JSON values.
            if serde_json::from_str::<Value>(s).is_ok() {
                Ok(s.clone())
            } else {
                Err(bad(format!("field `{field}` is not valid JSON")))
            }
        }
        Some(v) => Ok(v.to_string()),
    }
}

fn opt_json_text(obj: &Value, field: &str) -> Result<Option<String>, DbError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if serde_json::from_str::<Value>(s).is_ok() {
                Ok(Some(s.clone()))
            } else {
                Err(bad(format!("field `{field}` is not valid JSON")))
            }
        }
        Some(v) => Ok(Some(v.to_string())),
    }
}

fn rows_of<'a>(obj: &'a Value, field: &str) -> &'a [Value] {
    obj.get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn advance_board_seq(conn: &Connection, board_id: &str) -> Result<i64, DbError> {
    Ok(conn.query_row(
        "UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1 RETURNING seq",
        [board_id],
        |r| r.get(0),
    )?)
}

/// Imports a JSON export bundle into the local SQLite database inside one `BEGIN IMMEDIATE`
/// transaction. Re-running with the same bundle skips already-imported projects cleanly.
pub fn import_bundle(db: &Db, bundle: &Value) -> Result<ImportReport, DbError> {
    let version = bundle
        .get("format_version")
        .and_then(Value::as_i64)
        .ok_or_else(|| bad("missing `format_version`"))?;
    if version != 1 {
        return Err(bad(format!("unsupported export format_version: {version}")));
    }

    let owner = bundle
        .get("owner")
        .filter(|v| v.is_object())
        .ok_or_else(|| bad("missing `owner` object"))?;
    let exported_owner_id = req_str(owner, "id")?.to_ascii_lowercase();
    let owner_email = opt_str(owner, "email").map(str::to_ascii_lowercase);
    let owner_display_name = opt_str(owner, "display_name");
    let owner_created_at =
        opt_ts(owner, "created_at")?.unwrap_or_else(|| Timestamp::from_unix_ms(0).to_string());

    let projects = bundle
        .get("projects")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("missing `projects` array"))?;

    db.write(|conn| {
        let existing_user: Option<String> = conn
            .query_row(
                "SELECT id FROM users ORDER BY created_at, id LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;

        let (local_owner_id, remapped_owner, inserted_user) = match existing_user {
            None => {
                conn.execute(
                    "INSERT INTO users(id, email, display_name, created_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        exported_owner_id,
                        owner_email,
                        owner_display_name,
                        owner_created_at
                    ],
                )?;
                (exported_owner_id.clone(), false, true)
            }
            Some(existing) => {
                let remapped = !existing.eq_ignore_ascii_case(&exported_owner_id);
                (existing, remapped, false)
            }
        };

        let mut report = ImportReport::new(local_owner_id.clone(), remapped_owner);
        if inserted_user {
            report.inc_imported("users");
        } else {
            report.inc_skipped("users");
        }

        let remap_user = |raw: &str| -> String {
            let lower = raw.to_ascii_lowercase();
            if remapped_owner && lower == exported_owner_id {
                local_owner_id.clone()
            } else {
                lower
            }
        };

        for entry in projects {
            import_one_project(conn, entry, &remap_user, &mut report)?;
        }

        Ok(report)
    })
}

fn import_one_project(
    conn: &Connection,
    entry: &Value,
    remap_user: &impl Fn(&str) -> String,
    report: &mut ImportReport,
) -> Result<(), DbError> {
    let proj = entry
        .get("project")
        .filter(|v| v.is_object())
        .ok_or_else(|| bad("project entry missing `project` object"))?;
    let project_id = req_str(proj, "id")?.to_ascii_lowercase();

    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1)",
        [&project_id],
        |r| r.get(0),
    )?;
    if exists {
        report.inc_skipped("projects");
        for table in [
            "project_members",
            "project_lifecycle_events",
            "graph_sequences",
            "graph_contributions",
            "graph_node_heads",
            "graph_edge_heads",
            "graph_nodes",
            "graph_edges",
            "graph_node_provenance",
            "graph_edge_provenance",
            "graph_identities",
            "graph_node_public",
            "graph_code_retention",
            "whiteboards",
            "whiteboard_elements",
            "whiteboard_files",
            "journal_entries",
        ] {
            report.add_skipped(table, rows_of(entry, table).len());
        }
        return Ok(());
    }

    let title = req_str(proj, "title")?;
    let visibility = req_str(proj, "visibility")?;
    let owner_id = remap_user(req_str(proj, "owner_id")?);
    let archived_at = opt_ts(proj, "archived_at")?;
    let archived_visibility = opt_str(proj, "archived_visibility").map(str::to_owned);

    // Insert unarchived first so `*_archived_guard*` triggers allow child rows; archive at the end.
    conn.execute(
        "INSERT INTO projects(id, title, visibility, owner_id, archived_at, archived_visibility)
         VALUES (?1, ?2, ?3, ?4, NULL, NULL)",
        params![project_id, title, visibility, owner_id],
    )?;
    report.inc_imported("projects");

    // 1. project_members
    for row in rows_of(entry, "project_members") {
        let user_id = remap_user(req_str(row, "user_id")?);
        let role = req_str(row, "role")?;
        let removed_at = opt_ts(row, "removed_at")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO project_members(project_id, user_id, role, removed_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![project_id, user_id, role, removed_at],
        )?;
        if changed > 0 {
            report.inc_imported("project_members");
        } else {
            report.inc_skipped("project_members");
        }
    }
    // Ensure the local owner always has an active owner membership row.
    conn.execute(
        "INSERT OR IGNORE INTO project_members(project_id, user_id, role, removed_at)
         VALUES (?1, ?2, 'owner', NULL)",
        params![project_id, owner_id],
    )?;

    // 2. project_lifecycle_events
    for row in rows_of(entry, "project_lifecycle_events") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let project_name = req_str(row, "project_name")?;
        let action = req_str(row, "action")?;
        let actor_id = remap_user(req_str(row, "actor_id")?);
        let at = norm_ts(req_str(row, "at")?, "project_lifecycle_events.at")?;
        let old_value = opt_str(row, "old_value");
        let new_value = opt_str(row, "new_value");
        let changed = conn.execute(
            "INSERT OR IGNORE INTO project_lifecycle_events
               (id, project_id, project_name, action, actor_id, at, old_value, new_value)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                project_id,
                project_name,
                action,
                actor_id,
                at,
                old_value,
                new_value
            ],
        )?;
        if changed > 0 {
            report.inc_imported("project_lifecycle_events");
        } else {
            report.inc_skipped("project_lifecycle_events");
        }
    }

    // 3. Graph tables (circular head<->node/edge FKs are DEFERRABLE INITIALLY DEFERRED).
    for row in rows_of(entry, "graph_sequences") {
        let rev = req_i64(row, "revision")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_sequences(project_id, revision) VALUES (?1, ?2)",
            params![project_id, rev],
        )?;
        if changed > 0 {
            report.inc_imported("graph_sequences");
        } else {
            report.inc_skipped("graph_sequences");
        }
    }

    for row in rows_of(entry, "graph_contributions") {
        let id = req_str(row, "id")?;
        let actor_id = remap_user(req_str(row, "actor_id")?);
        let digest = req_str(row, "digest")?;
        let receipt = json_text(row, "receipt", "{}")?;
        let graph_revision = req_i64(row, "graph_revision")?;
        let applied_by = opt_str(row, "applied_by").unwrap_or("Reviewer");
        let created_at = norm_ts(
            req_str(row, "created_at")?,
            "graph_contributions.created_at",
        )?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_contributions
               (project_id, id, actor_id, digest, receipt, graph_revision, applied_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                project_id,
                id,
                actor_id,
                digest,
                receipt,
                graph_revision,
                applied_by,
                created_at
            ],
        )?;
        if changed > 0 {
            report.inc_imported("graph_contributions");
        } else {
            report.inc_skipped("graph_contributions");
        }
    }

    for row in rows_of(entry, "graph_node_heads") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let revision = req_i64(row, "revision")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_node_heads(project_id, id, revision)
             VALUES (?1, ?2, ?3)",
            params![project_id, id, revision],
        )?;
        if changed > 0 {
            report.inc_imported("graph_node_heads");
        } else {
            report.inc_skipped("graph_node_heads");
        }
    }

    for row in rows_of(entry, "graph_nodes") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let revision = req_i64(row, "revision")?;
        let ty = req_str(row, "type")?;
        let title = req_str(row, "title")?;
        let body = req_str(row, "body")?;
        let aliases = json_text(row, "aliases", "[]")?;
        let status = opt_str(row, "status");
        let namespace = req_str(row, "namespace")?;
        let client_key = opt_str(row, "client_key");
        let properties = json_text(row, "properties", "{}")?;
        let derivation = req_str(row, "derivation")?;
        let lifecycle = req_str(row, "lifecycle")?;
        let reason = opt_str(row, "reason");
        let merged_into = opt_str(row, "merged_into").map(str::to_ascii_lowercase);
        let created_by = remap_user(req_str(row, "created_by")?);
        let contribution_id = req_str(row, "contribution_id")?;
        let graph_revision = req_i64(row, "graph_revision")?;
        let created_at = norm_ts(req_str(row, "created_at")?, "graph_nodes.created_at")?;
        // AFTER INSERT trigger populates graph_nodes_fts and graph_nodes_tri automatically.
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_nodes
               (project_id, id, revision, type, title, body, aliases, status, namespace,
                client_key, properties, derivation, lifecycle, reason, merged_into,
                created_by, contribution_id, graph_revision, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                project_id,
                id,
                revision,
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
                contribution_id,
                graph_revision,
                created_at
            ],
        )?;
        if changed > 0 {
            report.inc_imported("graph_nodes");
        } else {
            report.inc_skipped("graph_nodes");
        }
    }

    for row in rows_of(entry, "graph_edge_heads") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let revision = req_i64(row, "revision")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_edge_heads(project_id, id, revision)
             VALUES (?1, ?2, ?3)",
            params![project_id, id, revision],
        )?;
        if changed > 0 {
            report.inc_imported("graph_edge_heads");
        } else {
            report.inc_skipped("graph_edge_heads");
        }
    }

    for row in rows_of(entry, "graph_edges") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let revision = req_i64(row, "revision")?;
        let ty = req_str(row, "type")?;
        let from_id = req_str(row, "from_id")?.to_ascii_lowercase();
        let to_id = req_str(row, "to_id")?.to_ascii_lowercase();
        let properties = json_text(row, "properties", "{}")?;
        let derivation = req_str(row, "derivation")?;
        let lifecycle = req_str(row, "lifecycle")?;
        let reason = opt_str(row, "reason");
        let created_by = remap_user(req_str(row, "created_by")?);
        let contribution_id = req_str(row, "contribution_id")?;
        let graph_revision = req_i64(row, "graph_revision")?;
        let created_at = norm_ts(req_str(row, "created_at")?, "graph_edges.created_at")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_edges
               (project_id, id, revision, type, from_id, to_id, properties, derivation,
                lifecycle, reason, created_by, contribution_id, graph_revision, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                project_id,
                id,
                revision,
                ty,
                from_id,
                to_id,
                properties,
                derivation,
                lifecycle,
                reason,
                created_by,
                contribution_id,
                graph_revision,
                created_at
            ],
        )?;
        if changed > 0 {
            report.inc_imported("graph_edges");
        } else {
            report.inc_skipped("graph_edges");
        }
    }

    for row in rows_of(entry, "graph_node_provenance") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let revision = req_i64(row, "revision")?;
        let ordinal = req_i64(row, "ordinal")?;
        let locator = json_text(row, "locator", "{}")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_node_provenance(project_id, id, revision, ordinal, locator)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, id, revision, ordinal, locator],
        )?;
        if changed > 0 {
            report.inc_imported("graph_node_provenance");
        } else {
            report.inc_skipped("graph_node_provenance");
        }
    }

    for row in rows_of(entry, "graph_edge_provenance") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let revision = req_i64(row, "revision")?;
        let ordinal = req_i64(row, "ordinal")?;
        let locator = json_text(row, "locator", "{}")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_edge_provenance(project_id, id, revision, ordinal, locator)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project_id, id, revision, ordinal, locator],
        )?;
        if changed > 0 {
            report.inc_imported("graph_edge_provenance");
        } else {
            report.inc_skipped("graph_edge_provenance");
        }
    }

    for row in rows_of(entry, "graph_identities") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let namespace = req_str(row, "namespace")?;
        let client_key = req_str(row, "client_key")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_identities(project_id, id, namespace, client_key)
             VALUES (?1, ?2, ?3, ?4)",
            params![project_id, id, namespace, client_key],
        )?;
        if changed > 0 {
            report.inc_imported("graph_identities");
        } else {
            report.inc_skipped("graph_identities");
        }
    }

    for row in rows_of(entry, "graph_node_public") {
        let node_id = req_str(row, "node_id")?.to_ascii_lowercase();
        let set_by_kind = req_str(row, "set_by_kind")?;
        let set_by = if set_by_kind == "human" {
            remap_user(req_str(row, "set_by")?)
        } else {
            req_str(row, "set_by")?.to_ascii_lowercase()
        };
        let set_at = norm_ts(req_str(row, "set_at")?, "graph_node_public.set_at")?;
        let graph_revision = req_i64(row, "graph_revision")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_node_public
               (project_id, node_id, set_by_kind, set_by, set_at, graph_revision)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                project_id,
                node_id,
                set_by_kind,
                set_by,
                set_at,
                graph_revision
            ],
        )?;
        if changed > 0 {
            report.inc_imported("graph_node_public");
        } else {
            report.inc_skipped("graph_node_public");
        }
    }

    for row in rows_of(entry, "graph_code_retention") {
        let boundary_revision = req_i64(row, "boundary_revision")?;
        let node_revisions_removed = row
            .get("node_revisions_removed")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let edge_revisions_removed = row
            .get("edge_revisions_removed")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let compacted_at = norm_ts(
            req_str(row, "compacted_at")?,
            "graph_code_retention.compacted_at",
        )?;
        let actor_id = remap_user(req_str(row, "actor_id")?);
        let changed = conn.execute(
            "INSERT OR IGNORE INTO graph_code_retention
               (project_id, boundary_revision, node_revisions_removed, edge_revisions_removed,
                compacted_at, actor_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                project_id,
                boundary_revision,
                node_revisions_removed,
                edge_revisions_removed,
                compacted_at,
                actor_id
            ],
        )?;
        if changed > 0 {
            report.inc_imported("graph_code_retention");
        } else {
            report.inc_skipped("graph_code_retention");
        }
    }

    // 4. Whiteboards (human boards first so AI boards' source_board_ids resolve).
    let mut boards: Vec<&Value> = rows_of(entry, "whiteboards").iter().collect();
    boards.sort_by_key(|b| usize::from(opt_str(b, "surface") == Some("ai")));
    for row in boards {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let surface = req_str(row, "surface")?;
        let name = req_str(row, "name")?;
        let archived = opt_bool_int(row, "archived");
        let created_by_kind = req_str(row, "created_by_kind")?;
        let created_by = if created_by_kind == "agent" {
            req_str(row, "created_by")?.to_ascii_lowercase()
        } else {
            remap_user(req_str(row, "created_by")?)
        };
        let source_board_ids = opt_json_text(row, "source_board_ids")?;
        let created_at = norm_ts(req_str(row, "created_at")?, "whiteboards.created_at")?;
        // AFTER INSERT trigger `whiteboards_seq_init` initializes whiteboard_seq(id, 0).
        let changed = conn.execute(
            "INSERT OR IGNORE INTO whiteboards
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
                source_board_ids,
                created_at
            ],
        )?;
        if changed > 0 {
            report.inc_imported("whiteboards");
        } else {
            report.inc_skipped("whiteboards");
        }
    }

    // 5. Whiteboard elements (re-sequenced contiguously 1..N per board).
    let mut elements: Vec<&Value> = rows_of(entry, "whiteboard_elements").iter().collect();
    elements.sort_by_key(|e| {
        (
            opt_str(e, "board_id").unwrap_or("").to_ascii_lowercase(),
            e.get("seq").and_then(Value::as_i64).unwrap_or(0),
        )
    });
    for row in elements {
        let board_id = req_str(row, "board_id")?.to_ascii_lowercase();
        let element_id = req_str(row, "element_id")?;
        let version = req_i64(row, "version")?.max(1);
        let version_nonce = req_i64(row, "version_nonce")?;
        let index = opt_str(row, "index");
        let is_deleted = opt_bool_int(row, "is_deleted");
        let data = json_text(row, "data", "{}")?;
        let author_kind = req_str(row, "author_kind")?;
        let author_id = if author_kind == "human" {
            remap_user(req_str(row, "author_id")?)
        } else {
            req_str(row, "author_id")?.to_ascii_lowercase()
        };
        let last_editor_kind = req_str(row, "last_editor_kind")?;
        let last_editor_id = if last_editor_kind == "human" {
            remap_user(req_str(row, "last_editor_id")?)
        } else {
            req_str(row, "last_editor_id")?.to_ascii_lowercase()
        };
        let last_human_edit_at = opt_ts(row, "last_human_edit_at")?;
        let derived_from = opt_json_text(row, "derived_from")?;

        let already: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM whiteboard_elements WHERE board_id = ?1 AND element_id = ?2)",
            params![board_id, element_id],
            |r| r.get(0),
        )?;
        if already {
            report.inc_skipped("whiteboard_elements");
            continue;
        }

        if author_kind == last_editor_kind && author_id == last_editor_id {
            let seq = advance_board_seq(conn, &board_id)?;
            conn.execute(
                "INSERT INTO whiteboard_elements
                   (board_id, element_id, version, version_nonce, \"index\", is_deleted, data,
                    author_kind, author_id, last_editor_kind, last_editor_id,
                    last_human_edit_at, derived_from, seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    board_id,
                    element_id,
                    version,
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
            // Cross-author edit: insert as author first, then update as last_editor.
            // If version == 1, bump to 2 on the update to satisfy `NEW.version > OLD.version`.
            let (init_ver, final_ver) = if version == 1 {
                (1, 2)
            } else {
                (version - 1, version)
            };
            let seq1 = advance_board_seq(conn, &board_id)?;
            conn.execute(
                "INSERT INTO whiteboard_elements
                   (board_id, element_id, version, version_nonce, \"index\", is_deleted, data,
                    author_kind, author_id, last_editor_kind, last_editor_id,
                    last_human_edit_at, derived_from, seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?8, ?9, ?10, ?11, ?12)",
                params![
                    board_id,
                    element_id,
                    init_ver,
                    version_nonce,
                    index,
                    0i64,
                    data,
                    author_kind,
                    author_id,
                    if author_kind == "human" {
                        last_human_edit_at.as_deref()
                    } else {
                        None
                    },
                    derived_from,
                    seq1
                ],
            )?;
            let seq2 = advance_board_seq(conn, &board_id)?;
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
        report.inc_imported("whiteboard_elements");
    }

    // 6. Whiteboard files (base64 -> BLOB).
    for row in rows_of(entry, "whiteboard_files") {
        let board_id = req_str(row, "board_id")?.to_ascii_lowercase();
        let sha256 = req_str(row, "sha256")?.to_ascii_lowercase();
        let mime = req_str(row, "mime")?;
        let data_b64 = req_str(row, "data")?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(data_b64)
            .map_err(|e| bad(format!("invalid base64 in whiteboard_files.data: {e}")))?;
        let computed_sha = format!("{:x}", Sha256::digest(&data));
        if computed_sha != sha256 {
            return Err(bad(format!(
                "whiteboard_files sha256 mismatch: expected {sha256}, got {computed_sha}"
            )));
        }
        let byte_size = data.len() as i64;
        let author_kind = req_str(row, "author_kind")?;
        let created_by = if author_kind == "human" {
            remap_user(req_str(row, "created_by")?)
        } else {
            req_str(row, "created_by")?.to_ascii_lowercase()
        };
        let created_at = norm_ts(req_str(row, "created_at")?, "whiteboard_files.created_at")?;

        let already: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM whiteboard_files WHERE board_id = ?1 AND sha256 = ?2)",
            params![board_id, sha256],
            |r| r.get(0),
        )?;
        if already {
            report.inc_skipped("whiteboard_files");
            continue;
        }
        conn.execute(
            "INSERT INTO whiteboard_files
               (board_id, sha256, mime, byte_size, data, created_by, author_kind, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                board_id,
                sha256,
                mime,
                byte_size,
                data,
                created_by,
                author_kind,
                created_at
            ],
        )?;
        report.inc_imported("whiteboard_files");
    }

    // 7. Journal entries.
    for row in rows_of(entry, "journal_entries") {
        let id = req_str(row, "id")?.to_ascii_lowercase();
        let journal = req_str(row, "journal")?;
        let author_kind = req_str(row, "author_kind")?;
        let author_id = if author_kind == "human" {
            remap_user(req_str(row, "author_id")?)
        } else {
            req_str(row, "author_id")?.to_ascii_lowercase()
        };
        let kind = req_str(row, "kind")?;
        let title = req_str(row, "title")?;
        let body_md = opt_str(row, "body_md").unwrap_or("");
        let tags = json_text(row, "tags", "[]")?;
        let done_at = opt_ts(row, "done_at")?;
        let archived_at = opt_ts(row, "archived_at")?;
        let created_at = norm_ts(req_str(row, "created_at")?, "journal_entries.created_at")?;
        let updated_at = norm_ts(req_str(row, "updated_at")?, "journal_entries.updated_at")?;
        let changed = conn.execute(
            "INSERT OR IGNORE INTO journal_entries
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
                archived_at,
                created_at,
                updated_at
            ],
        )?;
        if changed > 0 {
            report.inc_imported("journal_entries");
        } else {
            report.inc_skipped("journal_entries");
        }
    }

    // 8. Restore archived state if the exported project was archived.
    if let (Some(at), Some(vis)) = (archived_at, archived_visibility) {
        conn.execute(
            "UPDATE projects SET archived_at = ?2, archived_visibility = ?3 WHERE id = ?1",
            params![project_id, at, vis],
        )?;
    }

    Ok(())
}
