//! Persistence of the per-project scene document: snapshot + oplog in SQLite, the indexed
//! projection (`scene_nodes`, `scene_links`, FTS), and the legacy whiteboard/journal import.
//!
//! Every write (agent ops, local edits, remote imports, legacy catch-up) takes the project's
//! async lock, applies the change to a fork of the in-memory document, commits oplog +
//! projection in one SQLite transaction, and only then swaps the fork in. An error at any step
//! drops the fork, so memory and SQLite never diverge.

use crate::scene::{
    add_legacy, apply_ops_projected, ensure_repo_doc, layout, only_scene_roots, prepare_doc,
    project as project_rows, sync_backlinks, Created, LegacyBoard, LegacyElement,
    LegacyJournalEntry, LinkRow, Projected, SceneRow,
};
use cboard_core::scene::{SceneError, SceneOp};
use cboard_storage::{Db, DbError};
use loro::{ExportMode, LoroDoc};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};

/// Oplog entries folded into the snapshot once this many accumulate.
pub const COMPACT_AFTER: i64 = 1000;

/// Loro peer used only for the deterministic first legacy import of a never-shared project, so
/// re-running it reproduces identical ops. Local edits always use the project's random peer.
pub const MIGRATION_PEER: u64 = 0x0C0B_0A7D_5CE0_0001;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Local,
    Agent,
    Remote,
    Migration,
}

impl Origin {
    fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Agent => "agent",
            Self::Remote => "remote",
            Self::Migration => "migration",
        }
    }
}

/// Test-only failure injection points inside the write transaction.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// After the oplog row is written, before the projection.
    AfterOplog,
    /// During compaction, after the snapshot rewrite and before the oplog truncation.
    MidCompaction,
    /// On a project's first write, after the snapshot row is written, before the projection.
    AfterFirstSnapshot,
}

fn storage(e: impl std::fmt::Display) -> SceneError {
    SceneError::Storage(e.to_string())
}

/// `Db::write` needs an error type built from `rusqlite::Error`.
struct TxError(SceneError);

impl From<rusqlite::Error> for TxError {
    fn from(e: rusqlite::Error) -> Self {
        Self(storage(e))
    }
}

impl From<SceneError> for TxError {
    fn from(e: SceneError) -> Self {
        Self(e)
    }
}

fn random_peer() -> u64 {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("OS randomness");
    (u64::from_le_bytes(b) & 0x7fff_ffff_ffff_ffff).max(2)
}

/// Runs work that takes long without holding up the other tasks of this async thread. The work is not
/// a task of its own: dropping a request then leaves no write stored that nobody was told about.
fn blocking<T>(work: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current().map(|h| h.runtime_flavor()) {
        Ok(tokio::runtime::RuntimeFlavor::MultiThread) => tokio::task::block_in_place(work),
        _ => work(),
    }
}

struct Loaded {
    doc: LoroDoc,
    peer: u64,
    /// Whether `project_crdt_state` has a row for this project.
    persisted: bool,
    last_seq: i64,
}

type Slot = Arc<tokio::sync::Mutex<Option<Loaded>>>;

pub struct SceneStore {
    db: Arc<Db>,
    slots: Mutex<HashMap<String, Slot>>,
    compact_after: i64,
    fault: Mutex<Option<Fault>>,
    /// Remote imports rejected so far (lets tests wait for a rejection instead of sleeping).
    rejected_remote: AtomicU64,
}

/// Result of one committed write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteOutcome {
    pub created: Vec<Created>,
    /// Loro update bytes this write added (empty when nothing changed).
    pub update: Vec<u8>,
}

fn load(conn: &Connection, project: &str) -> Result<Loaded, SceneError> {
    let row: Option<(Vec<u8>, i64)> = conn
        .query_row(
            "SELECT snapshot, peer_id FROM project_crdt_state WHERE project_id = ?1",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(storage)?;
    let doc = LoroDoc::new();
    let (peer, persisted) = match &row {
        Some((_, p)) => (*p as u64, true),
        None => (random_peer(), false),
    };
    doc.set_peer_id(peer)
        .map_err(|e| storage(format!("{e:?}")))?;
    prepare_doc(&doc);
    if let Some((snap, _)) = &row {
        if !snap.is_empty() {
            doc.import(snap).map_err(|e| storage(format!("{e:?}")))?;
        }
    }
    let mut st = conn
        .prepare(
            "SELECT seq, update_blob FROM project_crdt_oplog WHERE project_id = ?1 ORDER BY seq",
        )
        .map_err(storage)?;
    let mut last_seq = 0;
    let rows = st
        .query_map([project], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
        .map_err(storage)?;
    for row in rows {
        let (seq, blob) = row.map_err(storage)?;
        doc.import(&blob).map_err(|e| storage(format!("{e:?}")))?;
        last_seq = seq;
    }
    Ok(Loaded {
        doc,
        peer,
        persisted,
        last_seq,
    })
}

/// One stored `scene_nodes` row, for diffing against the projection.
struct Stored {
    parent_id: Option<String>,
    kind: String,
    position: i64,
    depth: i64,
    title: String,
    text: String,
    meta: String,
    legacy_id: Option<String>,
    valid: i64,
}

impl Stored {
    fn matches(&self, r: &SceneRow, meta: &str) -> bool {
        self.parent_id == r.parent_id
            && self.kind == r.kind
            && self.position == r.position
            && self.depth == r.depth
            && self.title == r.title
            && self.text == r.text
            && self.meta == meta
            && self.legacy_id == r.legacy_id
            && self.valid == r.valid as i64
    }
}

/// Brings the project's projection rows in line with `doc`, writing only the rows that differ
/// (#332). Rewriting every row fired the `scene_nodes_fts_*` triggers per row and cost ~160 ms
/// on a 3k-row project; an unchanged row now costs one map lookup. `scene_links` stays a full
/// rebuild: its `target_layer` is resolved in SQL against the rows written above, and it has no
/// triggers. Rows keep their rowids across writes (the FTS index is keyed by rowid), so a manual
/// `VACUUM` that renumbers them would need an FTS rebuild; nothing here runs one.
pub fn write_projection(conn: &Connection, project: &str, doc: &LoroDoc) -> Result<(), SceneError> {
    let (rows, links) = project_rows(doc);
    write_rows(conn, project, &rows, &links)
}

fn write_rows(
    conn: &Connection,
    project: &str,
    rows: &[SceneRow],
    links: &[LinkRow],
) -> Result<(), SceneError> {
    let mut old: HashMap<String, Stored> = HashMap::with_capacity(rows.len());
    {
        let mut st = conn
            .prepare(
                "SELECT node_id, parent_id, kind, position, depth, title, text, meta, legacy_id, valid
                   FROM scene_nodes WHERE project_id = ?1",
            )
            .map_err(storage)?;
        let mut cur = st.query([project]).map_err(storage)?;
        while let Some(r) = cur.next().map_err(storage)? {
            old.insert(
                r.get(0).map_err(storage)?,
                Stored {
                    parent_id: r.get(1).map_err(storage)?,
                    kind: r.get(2).map_err(storage)?,
                    position: r.get(3).map_err(storage)?,
                    depth: r.get(4).map_err(storage)?,
                    title: r.get(5).map_err(storage)?,
                    text: r.get(6).map_err(storage)?,
                    meta: r.get(7).map_err(storage)?,
                    legacy_id: r.get(8).map_err(storage)?,
                    valid: r.get(9).map_err(storage)?,
                },
            );
        }
    }
    let mut ins = conn
        .prepare_cached(
            "INSERT INTO scene_nodes(project_id, node_id, parent_id, kind, position, depth, title, text, meta, legacy_id, valid)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .map_err(storage)?;
    let mut upd = conn
        .prepare_cached(
            "UPDATE scene_nodes SET parent_id = ?3, kind = ?4, position = ?5, depth = ?6, title = ?7,
                    text = ?8, meta = ?9, legacy_id = ?10, valid = ?11
              WHERE project_id = ?1 AND node_id = ?2",
        )
        .map_err(storage)?;
    for r in rows {
        let meta = r.meta.to_string();
        let args = params![
            project,
            r.node_id,
            r.parent_id,
            r.kind,
            r.position,
            r.depth,
            r.title,
            r.text,
            meta,
            r.legacy_id,
            r.valid as i64
        ];
        match old.remove(&r.node_id) {
            None => {
                ins.execute(args).map_err(storage)?;
            }
            Some(s) if !s.matches(r, &meta) => {
                upd.execute(args).map_err(storage)?;
            }
            Some(_) => {}
        }
    }
    let mut del = conn
        .prepare_cached("DELETE FROM scene_nodes WHERE project_id = ?1 AND node_id = ?2")
        .map_err(storage)?;
    for gone in old.keys() {
        del.execute(params![project, gone]).map_err(storage)?;
    }
    conn.execute("DELETE FROM scene_links WHERE project_id = ?1", [project])
        .map_err(storage)?;
    let mut link = conn
        .prepare_cached(
            "INSERT OR IGNORE INTO scene_links(project_id, source_node_id, link_kind, target, target_layer)
             VALUES (?1, ?2, ?3, ?4,
               CASE WHEN EXISTS (SELECT 1 FROM graph_node_heads WHERE project_id = ?1 AND id = ?4) THEN 'graph'
                    WHEN EXISTS (SELECT 1 FROM scene_nodes WHERE project_id = ?1 AND node_id = ?4 AND valid = 1) THEN 'scene'
                    ELSE 'unknown' END)",
        )
        .map_err(storage)?;
    for l in links {
        link.execute(params![project, l.source, l.kind.as_str(), l.target])
            .map_err(storage)?;
    }
    Ok(())
}

impl SceneStore {
    pub(crate) fn db(&self) -> &Arc<Db> {
        &self.db
    }

    pub fn new(db: Arc<Db>) -> Self {
        Self {
            db,
            slots: Mutex::new(HashMap::new()),
            compact_after: COMPACT_AFTER,
            fault: Mutex::new(None),
            rejected_remote: AtomicU64::new(0),
        }
    }

    #[doc(hidden)]
    pub fn with_compact_after(mut self, n: i64) -> Self {
        self.compact_after = n.max(1);
        self
    }

    #[doc(hidden)]
    pub fn inject_fault(&self, fault: Option<Fault>) {
        *self.fault.lock().unwrap_or_else(|p| p.into_inner()) = fault;
    }

    fn slot(&self, project: &str) -> Slot {
        let key = project.to_ascii_lowercase();
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        slots.entry(key).or_default().clone()
    }

    fn ensure_loaded<'a>(
        &self,
        guard: &'a mut tokio::sync::MutexGuard<'_, Option<Loaded>>,
        project: &str,
    ) -> Result<&'a mut Loaded, SceneError> {
        if guard.is_none() {
            let conn = self.db.writer();
            **guard = Some(load(&conn, project)?);
        }
        Ok(guard.as_mut().expect("loaded above"))
    }

    /// Read access to the current document (under the project lock).
    pub async fn read<T>(
        &self,
        project: &str,
        f: impl FnOnce(&LoroDoc) -> T,
    ) -> Result<T, SceneError> {
        let slot = self.slot(project);
        let mut guard = slot.lock().await;
        blocking(|| Ok(f(&self.ensure_loaded(&mut guard, project)?.doc)))
    }

    /// Applies agent or local operations atomically.
    pub async fn write_ops(
        &self,
        project: &str,
        ops: &[SceneOp],
        origin: Origin,
    ) -> Result<WriteOutcome, SceneError> {
        self.mutate(project, origin, |doc| {
            apply_ops_projected(doc, ops).map(|(created, p)| (created, Some(p)))
        })
        .await
    }

    /// The valid `RepoDoc` for a canonical repo doc `path`, created under the project lock when
    /// missing, so concurrent callers get one node. Returns its id and whether it was created; a
    /// hit changes nothing and writes nothing.
    pub async fn ensure_repo_doc(
        &self,
        project: &str,
        path: &str,
    ) -> Result<(String, bool), SceneError> {
        let mut found = None;
        self.mutate(project, Origin::Local, |doc| {
            found = Some(ensure_repo_doc(doc, path)?);
            Ok((Vec::new(), None))
        })
        .await?;
        Ok(found.expect("set by the successful change"))
    }

    /// Imports a Loro update from a remote peer.
    pub async fn import_remote(
        &self,
        project: &str,
        bytes: &[u8],
    ) -> Result<WriteOutcome, SceneError> {
        let out = self
            .mutate(project, Origin::Remote, |doc| {
                let before = doc.state_frontiers();
                doc.import(bytes).map_err(|e| storage(format!("{e:?}")))?;
                if !only_scene_roots(doc) {
                    return Err(storage("remote update is not a scene document"));
                }
                layout::settle(doc, &before)?;
                let projected = sync_backlinks(doc)?;
                doc.commit();
                Ok((Vec::new(), Some(projected)))
            })
            .await;
        if out.is_err() {
            self.rejected_remote.fetch_add(1, Ordering::Relaxed);
        }
        out
    }

    #[doc(hidden)]
    pub fn rejected_remote_imports(&self) -> u64 {
        self.rejected_remote.load(Ordering::Relaxed)
    }

    /// Phase B: adds legacy rows not yet in the scene through the normal write path.
    pub async fn catch_up_legacy(&self, project: &str) -> Result<usize, SceneError> {
        let (boards, journal) = {
            let conn = self.db.writer();
            read_legacy(&conn, project)?
        };
        let mut added = 0;
        self.mutate(project, Origin::Migration, |doc| {
            added = add_legacy(doc, &boards, &journal)?;
            Ok((Vec::new(), None))
        })
        .await?;
        Ok(added)
    }

    async fn mutate(
        &self,
        project: &str,
        origin: Origin,
        // The projection of the changed document when `change` already computed it.
        change: impl FnOnce(&LoroDoc) -> Result<(Vec<Created>, Option<Projected>), SceneError>,
    ) -> Result<WriteOutcome, SceneError> {
        let slot = self.slot(project);
        let mut guard = slot.lock().await;
        blocking(|| self.mutate_loaded(&mut guard, project, origin, change))
    }

    fn mutate_loaded(
        &self,
        guard: &mut tokio::sync::MutexGuard<'_, Option<Loaded>>,
        project: &str,
        origin: Origin,
        change: impl FnOnce(&LoroDoc) -> Result<(Vec<Created>, Option<Projected>), SceneError>,
    ) -> Result<WriteOutcome, SceneError> {
        let loaded = self.ensure_loaded(guard, project)?;
        let fork = loaded.doc.fork();
        fork.set_peer_id(loaded.peer)
            .map_err(|e| storage(format!("{e:?}")))?;
        prepare_doc(&fork);
        let (created, projected) = change(&fork)?;
        let update = fork
            .export(ExportMode::updates(&loaded.doc.oplog_vv()))
            .map_err(|e| storage(format!("{e:?}")))?;
        let changed = fork.oplog_vv() != loaded.doc.oplog_vv();
        if !changed {
            return Ok(WriteOutcome {
                created,
                update: Vec::new(),
            });
        }
        let (rows, links) = projected.unwrap_or_else(|| project_rows(&fork));
        let fault = *self.fault.lock().unwrap_or_else(|p| p.into_inner());
        let compact_after = self.compact_after;
        let (persisted, seq) = (loaded.persisted, loaded.last_seq + 1);
        let peer = loaded.peer;
        let new_seq = self
            .db
            .write(|conn| -> Result<i64, TxError> {
            let mut next = seq;
            if !persisted {
                // First write: the snapshot is the whole document; no oplog yet.
                let snap = fork.export(ExportMode::Snapshot).map_err(|e| storage(format!("{e:?}")))?;
                conn.execute(
                    "INSERT INTO project_crdt_state(project_id, snapshot, peer_id) VALUES (?1, ?2, ?3)",
                    params![project, snap, peer as i64],
                )
                .map_err(storage)?;
                if fault == Some(Fault::AfterFirstSnapshot) {
                    return Err(TxError(SceneError::Storage("injected fault after first snapshot".into())));
                }
                next = 0;
            } else {
                conn.execute(
                    "INSERT INTO project_crdt_oplog(project_id, seq, update_blob, origin) VALUES (?1, ?2, ?3, ?4)",
                    params![project, seq, update, origin.as_str()],
                )
                .map_err(storage)?;
                if fault == Some(Fault::AfterOplog) {
                    return Err(TxError(SceneError::Storage("injected fault after oplog".into())));
                }
                if seq >= compact_after {
                    let snap = fork.export(ExportMode::Snapshot).map_err(|e| storage(format!("{e:?}")))?;
                    conn.execute(
                        "UPDATE project_crdt_state SET snapshot = ?2, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE project_id = ?1",
                        params![project, snap],
                    )
                    .map_err(storage)?;
                    if fault == Some(Fault::MidCompaction) {
                        return Err(TxError(SceneError::Storage("injected fault mid compaction".into())));
                    }
                    conn.execute("DELETE FROM project_crdt_oplog WHERE project_id = ?1", [project])
                        .map_err(storage)?;
                    next = 0;
                }
            }
            write_rows(conn, project, &rows, &links)?;
            Ok(next)
        })
            .map_err(|e| e.0)?;
        loaded.doc = fork;
        loaded.persisted = true;
        loaded.last_seq = new_seq;
        Ok(WriteOutcome { created, update })
    }
}

fn read_legacy(
    conn: &Connection,
    project: &str,
) -> Result<(Vec<LegacyBoard>, Vec<LegacyJournalEntry>), SceneError> {
    let mut boards = Vec::new();
    let mut st = conn
        .prepare("SELECT id, name, surface, archived, created_at FROM whiteboards WHERE project_id = ?1 ORDER BY created_at, id")
        .map_err(storage)?;
    let rows = st
        .query_map([project], |r| {
            Ok(LegacyBoard {
                id: r.get(0)?,
                name: r.get(1)?,
                surface: r.get(2)?,
                archived: r.get::<_, i64>(3)? != 0,
                created_at: r.get(4)?,
                elements: Vec::new(),
            })
        })
        .map_err(storage)?;
    for b in rows {
        boards.push(b.map_err(storage)?);
    }
    let mut el = conn
        .prepare(
            "SELECT element_id, data, \"index\", author_kind, author_id FROM whiteboard_elements
              WHERE board_id = ?1 AND is_deleted = 0 ORDER BY \"index\", element_id",
        )
        .map_err(storage)?;
    for b in &mut boards {
        let rows = el
            .query_map([&b.id], |r| {
                Ok(LegacyElement {
                    element_id: r.get(0)?,
                    data: r.get(1)?,
                    index: r.get(2)?,
                    author_kind: r.get(3)?,
                    author_id: r.get(4)?,
                })
            })
            .map_err(storage)?;
        for e in rows {
            b.elements.push(e.map_err(storage)?);
        }
    }
    let mut js = conn
        .prepare(
            "SELECT id, journal, author_kind, author_id, kind, title, body_md, tags, done_at, archived_at, created_at, updated_at
               FROM journal_entries WHERE project_id = ?1 ORDER BY created_at, id",
        )
        .map_err(storage)?;
    let rows = js
        .query_map([project], |r| {
            Ok(LegacyJournalEntry {
                id: r.get(0)?,
                journal: r.get(1)?,
                author_kind: r.get(2)?,
                author_id: r.get(3)?,
                kind: r.get(4)?,
                title: r.get(5)?,
                body_md: r.get(6)?,
                tags: r.get(7)?,
                done_at: r.get(8)?,
                archived_at: r.get(9)?,
                created_at: r.get(10)?,
                updated_at: r.get(11)?,
            })
        })
        .map_err(storage)?;
    let journal = rows.collect::<Result<Vec<_>, _>>().map_err(storage)?;
    Ok((boards, journal))
}

/// Phase A for one project, inside the migration transaction: the first legacy import, written
/// as the initial snapshot. Uses [`MIGRATION_PEER`] only when the project has never been shared
/// (no `project_sync_rooms` row), so a re-run on another copy of the same data cannot reuse
/// that peer's counters for different content.
pub fn migrate_project_legacy(conn: &Connection, project: &str) -> Result<usize, SceneError> {
    let has_state: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM project_crdt_state WHERE project_id = ?1)",
            [project],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if has_state {
        return Ok(0);
    }
    let (boards, journal) = read_legacy(conn, project)?;
    if boards.is_empty() && journal.is_empty() {
        return Ok(0);
    }
    let shared: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM project_sync_rooms WHERE project_id = ?1)",
            [project],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let doc = LoroDoc::new();
    doc.set_peer_id(if shared {
        random_peer()
    } else {
        MIGRATION_PEER
    })
    .map_err(|e| storage(format!("{e:?}")))?;
    prepare_doc(&doc);
    let added = add_legacy(&doc, &boards, &journal)?;
    let snap = doc
        .export(ExportMode::Snapshot)
        .map_err(|e| storage(format!("{e:?}")))?;
    // Later local edits use a fresh random peer, never the migration peer.
    conn.execute(
        "INSERT INTO project_crdt_state(project_id, snapshot, peer_id, migrated_legacy) VALUES (?1, ?2, ?3, 1)",
        params![project, snap, random_peer() as i64],
    )
    .map_err(storage)?;
    write_projection(conn, project, &doc)?;
    Ok(added)
}

/// Migration hook for `cboard_storage::migrate::migrate_with_hook`: runs Phase A for every
/// project inside migration 3's transaction.
pub fn migration_hook(conn: &Connection, version: i64) -> Result<(), DbError> {
    if version != 3 {
        return Ok(());
    }
    let projects: Vec<String> = {
        let mut st = conn.prepare("SELECT id FROM projects ORDER BY id")?;
        let rows = st.query_map([], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for p in projects {
        migrate_project_legacy(conn, &p).map_err(|e| {
            DbError::coded(
                cboard_core::error::DbCode::Internal,
                format!("scene migration failed for project {p}: {e}"),
            )
        })?;
    }
    Ok(())
}

/// `migrate` plus the scene layer's Phase A in the same transaction as migration 3.
pub fn migrate_all(db: &Db) -> Result<Vec<i64>, DbError> {
    cboard_storage::migrate::migrate_with_hook(db, &migration_hook)
}
