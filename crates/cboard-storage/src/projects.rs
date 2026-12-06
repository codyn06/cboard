//! Projects: create, archive, restore, delete, rename, visibility (migrations 011, 013, 022, 007).
//! Authorization is the function's own, exactly as the PL/pgSQL functions had it: owner-only
//! lifecycle, owner/admin settings; failures are typed `CBnnn` errors.

use crate::{access::member_role, Db, DbError};
use cboard_core::{
    error::DbCode,
    policy::Role,
    seams::IdGen,
    text::{js_trim, utf16_len},
    time::Timestamp,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

/// An owner may own at most this many projects (`MAX_OWNED_PROJECTS`).
pub const MAX_OWNED_PROJECTS: i64 = 50;

struct Row {
    title: String,
    visibility: String,
    archived: bool,
}

fn coded(code: DbCode, message: &str) -> DbError {
    DbError::coded(code, message)
}

fn valid_title(raw: &str) -> Result<&str, DbError> {
    let t = js_trim(raw);
    if (1..=200).contains(&utf16_len(t)) {
        Ok(t)
    } else {
        Err(coded(DbCode::BadInput, "title must be 1 to 200 characters"))
    }
}

fn valid_visibility(v: &str) -> Result<&str, DbError> {
    if matches!(v, "private" | "public") {
        Ok(v)
    } else {
        Err(coded(
            DbCode::BadInput,
            "visibility must be private or public",
        ))
    }
}

fn row(conn: &Connection, project: &str) -> Result<Option<Row>, DbError> {
    Ok(conn
        .query_row(
            "SELECT title, visibility, archived_at IS NOT NULL FROM projects WHERE id=?1",
            [project],
            |r| {
                Ok(Row {
                    title: r.get(0)?,
                    visibility: r.get(1)?,
                    archived: r.get(2)?,
                })
            },
        )
        .optional()?)
}

#[allow(clippy::too_many_arguments)]
fn event(
    conn: &Connection,
    ids: &dyn IdGen,
    now: Timestamp,
    project: &str,
    name: &str,
    action: &str,
    actor: &str,
    values: (Option<&str>, Option<&str>),
) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO project_lifecycle_events(id, project_id, project_name, action, actor_id, at, old_value, new_value)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        (
            ids.new_id().to_string(),
            project,
            name,
            action,
            actor,
            now.to_string(),
            values.0,
            values.1,
        ),
    )?;
    Ok(())
}

/// `cboard_create_project` plus the default boards (007): the owner membership, a "Human board"
/// and an "AI board" (created by the system; the `whiteboards_seq_init` trigger adds their
/// sequences). Returns `{id, title, visibility}`.
pub fn create(
    db: &Db,
    ids: &dyn IdGen,
    now: Timestamp,
    actor: &str,
    title: &str,
    visibility: &str,
) -> Result<Value, DbError> {
    let actor = actor.to_ascii_lowercase();
    db.write(|conn| {
        let known: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM users WHERE id=?1)",
            [&actor],
            |r| r.get(0),
        )?;
        if !known {
            return Err(coded(DbCode::Forbidden, "unknown user"));
        }
        let title = valid_title(title)?;
        let visibility = valid_visibility(visibility)?;
        let owned: i64 = conn.query_row(
            "SELECT count(*) FROM projects WHERE owner_id=?1",
            [&actor],
            |r| r.get(0),
        )?;
        if owned >= MAX_OWNED_PROJECTS {
            return Err(coded(DbCode::Conflict, "too many projects"));
        }
        let id = ids.new_id().to_string();
        conn.execute(
            "INSERT INTO projects(id, title, visibility, owner_id) VALUES (?1,?2,?3,?4)",
            (&id, title, visibility, &actor),
        )?;
        conn.execute(
            "INSERT INTO project_members(project_id, user_id, role) VALUES (?1,?2,'owner')",
            (&id, &actor),
        )?;
        for (surface, name) in [("human", "Human board"), ("ai", "AI board")] {
            conn.execute(
                "INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind, created_at)
                 VALUES (?1,?2,?3,?4,?5,'system',?6)",
                (ids.new_id().to_string(), &id, surface, name, &actor, now.to_string()),
            )?;
        }
        Ok(json!({"id": id, "title": title, "visibility": visibility}))
    })
}

/// Owner check shared by the lifecycle calls. One error for "not the owner", "not a member" and
/// "no such project": no existence oracle.
fn lifecycle_project(conn: &Connection, actor: &str, project: &str) -> Result<Row, DbError> {
    let denied = || coded(DbCode::Forbidden, "only the project owner may do this");
    if member_role(conn, project, actor)? != Some(Role::Owner) {
        return Err(denied());
    }
    row(conn, project)?.ok_or_else(denied)
}

/// Archive: reversible, hides the project from public view and freezes it (CB451 on writes).
pub fn archive(
    db: &Db,
    ids: &dyn IdGen,
    now: Timestamp,
    actor: &str,
    project: &str,
) -> Result<(), DbError> {
    let (actor, project) = (actor.to_ascii_lowercase(), project.to_ascii_lowercase());
    db.write(|conn| {
        let p = lifecycle_project(conn, &actor, &project)?;
        if p.archived {
            return Err(coded(DbCode::Conflict, "project is already archived"));
        }
        conn.execute(
            "UPDATE projects SET archived_at=?2, archived_visibility=visibility, visibility='private' WHERE id=?1",
            (&project, now.to_string()),
        )?;
        event(conn, ids, now, &project, &p.title, "archive", &actor, (None, None))
    })
}

pub fn restore(
    db: &Db,
    ids: &dyn IdGen,
    now: Timestamp,
    actor: &str,
    project: &str,
) -> Result<(), DbError> {
    let (actor, project) = (actor.to_ascii_lowercase(), project.to_ascii_lowercase());
    db.write(|conn| {
        let p = lifecycle_project(conn, &actor, &project)?;
        if !p.archived {
            return Err(coded(DbCode::Conflict, "project is not archived"));
        }
        conn.execute(
            "UPDATE projects SET visibility=archived_visibility, archived_at=NULL, archived_visibility=NULL WHERE id=?1",
            [&project],
        )?;
        event(conn, ids, now, &project, &p.title, "restore", &actor, (None, None))
    })
}

/// Permanent. Refuses unless the project is archived and the name matches exactly. Children go in
/// the order of 013:119-154 (+020), minus the dropped tables; the tombstone event outlives them.
pub fn delete(
    db: &Db,
    ids: &dyn IdGen,
    now: Timestamp,
    actor: &str,
    project: &str,
    confirm_name: &str,
) -> Result<(), DbError> {
    let (actor, project) = (actor.to_ascii_lowercase(), project.to_ascii_lowercase());
    db.write(|conn| {
        let p = lifecycle_project(conn, &actor, &project)?;
        if !p.archived {
            return Err(coded(DbCode::Conflict, "archive the project before deleting it"));
        }
        if confirm_name != p.title {
            return Err(coded(DbCode::BadInput, "confirmation name does not match"));
        }
        // The append-only guards let a DELETE through only for a project listed here; the row is
        // removed again before COMMIT, so a committed row never exists.
        conn.execute("INSERT INTO project_delete_guard(project_id) VALUES (?1)", [&project])?;
        let boards = "board_id IN (SELECT id FROM whiteboards WHERE project_id=?1)";
        for table in [
            "journal_entries",
            "whiteboard_element_log",
            "whiteboard_files",
            "whiteboard_elements",
            "whiteboard_seq",
        ] {
            let scope = if table == "journal_entries" { "project_id=?1" } else { boards };
            conn.execute(&format!("DELETE FROM {table} WHERE {scope}"), [&project])?;
        }
        for table in [
            "whiteboards",
            "graph_node_provenance",
            "graph_edge_provenance",
            "graph_identities",
            "graph_edges",
            "graph_nodes",
            "graph_edge_heads",
            "graph_node_heads",
            "graph_contributions",
            "graph_sequences",
        ] {
            conn.execute(&format!("DELETE FROM {table} WHERE project_id=?1"), [&project])?;
        }
        conn.execute(
            "DELETE FROM access_tokens WHERE grant_id IN (SELECT id FROM agent_grants WHERE project_id=?1)",
            [&project],
        )?;
        let clients: String = conn.query_row(
            "SELECT coalesce(json_group_array(DISTINCT client_id), '[]') FROM agent_grants WHERE project_id=?1",
            [&project],
            |r| r.get(0),
        )?;
        conn.execute("DELETE FROM agent_grants WHERE project_id=?1", [&project])?;
        // A token's client is created with its grant (010): drop it once no grant uses it.
        conn.execute(
            "DELETE FROM agent_clients WHERE id IN (SELECT value FROM json_each(?1))
               AND NOT EXISTS (SELECT 1 FROM agent_grants g WHERE g.client_id = agent_clients.id)",
            [&clients],
        )?;
        conn.execute("DELETE FROM project_members WHERE project_id=?1", [&project])?;
        conn.execute("DELETE FROM projects WHERE id=?1", [&project])?;
        event(conn, ids, now, &project, &p.title, "delete", &actor, (None, None))?;
        conn.execute("DELETE FROM project_delete_guard WHERE project_id=?1", [&project])?;
        Ok(())
    })
}

/// Role gate of rename and visibility (`cboard_settings_project`). Archived projects are refused
/// with CB409, which the API reports as 409 CONFLICT (spec 8.1 item 8).
fn settings_project(
    conn: &Connection,
    actor: &str,
    project: &str,
    owner_only: bool,
) -> Result<Row, DbError> {
    let not_found = || coded(DbCode::NotFound, "not found");
    let role = member_role(conn, project, actor)?.ok_or_else(not_found)?;
    let p = row(conn, project)?.ok_or_else(not_found)?;
    if !matches!(role, Role::Owner | Role::Admin) || (owner_only && role != Role::Owner) {
        return Err(coded(DbCode::Forbidden, "not allowed for your role"));
    }
    if p.archived {
        return Err(coded(DbCode::Conflict, "project is archived"));
    }
    Ok(p)
}

/// Owner or admin. Returns the stored (trimmed) title; the role is checked before the title.
pub fn rename(
    db: &Db,
    ids: &dyn IdGen,
    now: Timestamp,
    actor: &str,
    project: &str,
    title: &str,
) -> Result<String, DbError> {
    let (actor, project) = (actor.to_ascii_lowercase(), project.to_ascii_lowercase());
    db.write(|conn| {
        let p = settings_project(conn, &actor, &project, false)?;
        let title = valid_title(title)?;
        if title != p.title {
            conn.execute(
                "UPDATE projects SET title=?2 WHERE id=?1",
                (&project, title),
            )?;
            event(
                conn,
                ids,
                now,
                &project,
                title,
                "rename",
                &actor,
                (Some(&p.title), Some(title)),
            )?;
        }
        Ok(title.to_owned())
    })
}

/// Owner only. Setting the current value writes nothing. Returns the stored visibility.
pub fn set_visibility(
    db: &Db,
    ids: &dyn IdGen,
    now: Timestamp,
    actor: &str,
    project: &str,
    visibility: &str,
) -> Result<String, DbError> {
    let (actor, project) = (actor.to_ascii_lowercase(), project.to_ascii_lowercase());
    db.write(|conn| {
        let p = settings_project(conn, &actor, &project, true)?;
        let visibility = valid_visibility(visibility)?;
        if visibility != p.visibility {
            conn.execute(
                "UPDATE projects SET visibility=?2 WHERE id=?1",
                (&project, visibility),
            )?;
            let values = (Some(p.visibility.as_str()), Some(visibility));
            event(
                conn,
                ids,
                now,
                &project,
                &p.title,
                "visibility",
                &actor,
                values,
            )?;
        }
        Ok(visibility.to_owned())
    })
}
