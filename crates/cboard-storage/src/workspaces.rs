//! The local repository root bound to a project (#312): Workspace Docs (`docs/`) and Active Runs
//! (`.cboard/runs/`) are read from it. Storage keeps the string as given; the server validates and
//! canonicalizes it first.

use cboard_core::time::Timestamp;
use rusqlite::{Connection, OptionalExtension};

/// The bound root of `project`, if any.
pub fn get_root(conn: &Connection, project: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT root FROM project_workspaces WHERE project_id=?1",
        [project],
        |r| r.get(0),
    )
    .optional()
}

/// Binds (or rebinds) `project` to `root`.
pub fn set_root(
    conn: &Connection,
    project: &str,
    root: &str,
    now: Timestamp,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO project_workspaces (project_id, root, bound_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(project_id) DO UPDATE SET root=excluded.root, bound_at=excluded.bound_at",
        (project, root, now.to_string()),
    )?;
    Ok(())
}

/// Unbinds `project`'s workspace root, if any.
pub fn clear_root(conn: &Connection, project: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM project_workspaces WHERE project_id=?1",
        [project],
    )?;
    Ok(())
}
