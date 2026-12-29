//! A new project that is written in many short transactions, so that a large one does not keep
//! other writes waiting.
//!
//! INV: until `publish` commits, the project has no members and is listed in
//! `project_delete_guard`. So nobody can see it, and what a crash leaves behind is deleted by
//! `clear_up`, also in a database restored from a copy.

use crate::{
    db::{Db, DbError},
    projects::MAX_OWNED_PROJECTS,
};
use cboard_core::error::DbCode;
use rusqlite::Connection;
use std::{
    fs::{File, OpenOptions, TryLockError},
    sync::MutexGuard,
    time::{Duration, Instant},
};

/// Held for as long as a project is being written, so that nobody clears it up.
const LOCK_FILE: &str = "import.lock";
/// A transaction that has been open for this long is committed.
const LONGEST: Duration = Duration::from_millis(40);
/// Then others get their turn. Another process asks at most every 100 ms.
const PAUSE: Duration = Duration::from_millis(15);

/// Tables whose rows belong to a board, before those that belong to the project.
const BY_BOARD: [&str; 4] = [
    "whiteboard_element_log",
    "whiteboard_files",
    "whiteboard_elements",
    "whiteboard_seq",
];
const BY_PROJECT: [&str; 21] = [
    "whiteboards",
    "journal_entries",
    "graph_node_provenance",
    "graph_edge_provenance",
    "graph_identities",
    "graph_node_public",
    "graph_code_retention",
    "graph_edges",
    "graph_nodes",
    "graph_edge_heads",
    "graph_node_heads",
    "graph_contributions",
    "graph_sequences",
    "project_assets",
    "project_crdt_state",
    "project_crdt_oplog",
    "project_sync_rooms",
    "project_scene_rooms",
    "project_workspaces",
    "scene_links",
    "scene_nodes",
];

/// Every table that may hold rows of a staged project, with the condition for its rows (`?1`).
fn tables() -> impl Iterator<Item = (&'static str, &'static str)> {
    let by_board = "board_id IN (SELECT id FROM whiteboards WHERE project_id = ?1)";
    (BY_BOARD.into_iter().map(move |t| (t, by_board)))
        .chain(BY_PROJECT.into_iter().map(|t| (t, "project_id = ?1")))
}

pub struct Staged<'a> {
    db: &'a Db,
    /// Without foreign keys, because rows refer to rows of a later transaction. `publish` checks
    /// them.
    conn: Connection,
    /// The app's own writer is held too: those who wait for it wake at once, while those who wait
    /// for the file have to ask again.
    open: Option<(MutexGuard<'a, Connection>, Instant)>,
    project: Option<String>,
    _lock: File,
}

fn lock(db: &Db, wait: bool) -> Result<Option<File>, DbError> {
    let path = db
        .path()
        .ok_or_else(|| DbError::Setup("a project cannot be staged in memory".into()))?
        .with_file_name(LOCK_FILE);
    let failed = |e: std::io::Error| DbError::Setup(format!("{}: {e}", path.display()));
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(failed)?;
    if wait {
        file.lock().map_err(failed)?;
        return Ok(Some(file));
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(failed(e)),
    }
}

/// Deletes what an import left behind when it was interrupted. Does nothing while one runs.
pub fn clear_up(db: &Db) -> Result<(), DbError> {
    match lock(db, false)? {
        Some(lock) => Staged::with_lock(db, lock).map(drop),
        None => Ok(()),
    }
}

impl<'a> Staged<'a> {
    /// Waits until no other project is being written.
    pub fn new(db: &'a Db) -> Result<Self, DbError> {
        let lock = lock(db, true)?
            .ok_or_else(|| DbError::Setup("another project is being imported".into()))?;
        Self::with_lock(db, lock)
    }

    fn with_lock(db: &'a Db, lock: File) -> Result<Self, DbError> {
        let mut staged = Self {
            db,
            conn: db.staging_connection()?,
            open: None,
            project: None,
            _lock: lock,
        };
        let left: Vec<String> = staged
            .conn
            .prepare(
                "SELECT project_id FROM project_delete_guard g WHERE NOT EXISTS
                   (SELECT 1 FROM project_members m WHERE m.project_id = g.project_id)",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for project in left {
            staged.discard(&project)?;
        }
        Ok(staged)
    }

    /// Makes the project, which takes one of the owner's places.
    pub fn start(&mut self, project: &str, title: &str, owner: &str) -> Result<(), DbError> {
        self.write(|conn| {
            let owned: i64 = conn.query_row(
                "SELECT count(*) FROM projects WHERE owner_id = ?1",
                [owner],
                |r| r.get(0),
            )?;
            if owned >= MAX_OWNED_PROJECTS {
                return Err(DbError::coded(DbCode::Conflict, "too many projects"));
            }
            conn.execute(
                "INSERT INTO projects(id, title, visibility, owner_id) VALUES (?1, ?2, 'private', ?3)",
                [project, title, owner],
            )?;
            conn.execute(
                "INSERT INTO project_delete_guard(project_id) VALUES (?1)",
                [project],
            )?;
            Ok(())
        })?;
        self.project = Some(project.to_owned());
        self.commit()
    }

    /// Runs `f` in the open transaction or a new one, and commits when it has been open for long.
    /// After an error the project must be dropped.
    pub fn write<T, E: From<rusqlite::Error>>(
        &mut self,
        f: impl FnOnce(&Connection) -> Result<T, E>,
    ) -> Result<T, E> {
        if self.open.is_none() {
            let writer = self.db.writer();
            self.conn.execute_batch("BEGIN IMMEDIATE")?;
            self.open = Some((writer, Instant::now()));
        }
        let done = f(&self.conn)?;
        if self
            .open
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() > LONGEST)
        {
            self.commit_now()?;
            std::thread::sleep(PAUSE);
        }
        Ok(done)
    }

    /// Commits, for a caller that will not write for a while.
    pub fn commit(&mut self) -> Result<(), DbError> {
        Ok(self.commit_now()?)
    }

    fn commit_now(&mut self) -> rusqlite::Result<()> {
        if self.open.is_some() {
            self.conn.execute_batch("COMMIT")?;
            // The writer first: a checkpoint does not keep others from writing.
            self.open = None;
            // The rows are stored whether or not this works.
            let _ = self
                .conn
                .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()));
        }
        Ok(())
    }

    /// Checks the references between the rows, then makes the project visible to its owner in the
    /// transaction that also runs `f`.
    pub fn publish<E: From<rusqlite::Error> + From<DbError>>(
        mut self,
        f: impl FnOnce(&Connection) -> Result<(), E>,
    ) -> Result<(), E> {
        self.commit()?;
        let project = self
            .project
            .clone()
            .ok_or_else(|| DbError::Setup("no project was started".into()))?;
        check_references(&self.conn, &project)?;
        self.write(|conn| {
            f(conn)?;
            conn.execute(
                "INSERT INTO project_members(project_id, user_id, role)
                 SELECT id, owner_id, 'owner' FROM projects WHERE id = ?1",
                [&project],
            )?;
            conn.execute(
                "DELETE FROM project_delete_guard WHERE project_id = ?1",
                [&project],
            )?;
            Ok::<_, E>(())
        })?;
        self.commit()?;
        self.project = None;
        Ok(())
    }

    /// Deletes a project that nobody has seen, and no other.
    fn discard(&mut self, project: &str) -> Result<(), DbError> {
        let hidden: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = ?1)
                AND NOT EXISTS (SELECT 1 FROM project_members WHERE project_id = ?1)",
            [project],
            |r| r.get(0),
        )?;
        if !hidden {
            return Ok(());
        }
        for (table, rows) in tables() {
            // A row can hold a file of 50 MB.
            let limit = if matches!(table, "whiteboard_files" | "project_assets") {
                1
            } else {
                200
            };
            let delete = format!(
                "DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE {rows} LIMIT {limit})"
            );
            while self.write(|conn| conn.prepare_cached(&delete)?.execute([project]))? > 0 {}
        }
        self.write(|conn| {
            conn.execute("DELETE FROM projects WHERE id = ?1", [project])?;
            conn.execute(
                "DELETE FROM project_delete_guard WHERE project_id = ?1",
                [project],
            )
        })?;
        self.commit()
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if self.open.is_some() {
            let _ = self.conn.execute_batch("ROLLBACK");
            self.open = None;
        }
        if let Some(project) = self.project.take() {
            if let Err(e) = self.discard(&project) {
                cboard_core::log_error!(
                    "cboard: a project that was not imported is still stored: {e}"
                );
            }
        }
    }
}

/// What foreign keys would have checked, for the rows of one project.
fn check_references(conn: &Connection, project: &str) -> Result<(), DbError> {
    for (table, rows) in tables() {
        let mut keys: std::collections::BTreeMap<i64, (String, Vec<(String, String)>)> =
            Default::default();
        let mut st = conn.prepare(
            "SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?1) ORDER BY id, seq",
        )?;
        let mut found = st.query([table])?;
        while let Some(r) = found.next()? {
            let key = keys.entry(r.get(0)?).or_default();
            key.0 = r.get(1)?;
            key.1.push((r.get(2)?, r.get(3)?));
        }
        for (parent, columns) in keys.values() {
            let all = |f: &dyn Fn(&(String, String)) -> String| {
                columns.iter().map(f).collect::<Vec<_>>().join(" AND ")
            };
            let missing: bool = conn.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM {table} c WHERE {rows} AND {}
                       AND NOT EXISTS (SELECT 1 FROM {parent} p WHERE {}))",
                    all(&|(from, _)| format!("c.\"{from}\" IS NOT NULL")),
                    all(&|(from, to)| format!("p.\"{to}\" = c.\"{from}\"")),
                ),
                [project],
                |r| r.get(0),
            )?;
            if missing {
                return Err(DbError::coded(
                    DbCode::BadInput,
                    format!("a row of {table} refers to a row of {parent} that is not there"),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table that is added later must be cleared up too, or be named here.
    #[test]
    fn every_table_of_a_project_is_listed() {
        // Members make a project visible; nobody can be granted one that is hidden; events and the
        // guard are written with the last step.
        let other = [
            "project_members",
            "project_lifecycle_events",
            "project_delete_guard",
            "agent_grants",
        ];
        let db = Db::open_in_memory().unwrap();
        crate::migrate::migrate(&db).unwrap();
        let conn = db.writer();
        let mut st = conn
            .prepare(
                "SELECT DISTINCT m.name FROM sqlite_master m, pragma_table_info(m.name) c
                  WHERE m.type = 'table' AND c.name IN ('project_id', 'board_id') ORDER BY 1",
            )
            .unwrap();
        let mut found: Vec<String> = st
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        found.retain(|t| !other.contains(&t.as_str()));
        let mut listed: Vec<_> = tables().map(|(t, _)| t).collect();
        listed.sort();
        assert_eq!(found, listed);
    }
}
