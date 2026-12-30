//! Persistence of the per-project scene document: snapshot + oplog in SQLite, the indexed
//! projection (`scene_nodes`, `scene_links`, FTS), and the legacy whiteboard/journal import.
//!
//! Every write (agent ops, local edits, remote imports, legacy catch-up) takes the project's
//! async lock, takes the document out of its slot, changes it, and commits oplog + projection in
//! one SQLite transaction. Only then does the document go back. An error at any step drops it, and
//! the next use loads it from SQLite again, so memory and SQLite never diverge.
//!
//! The update log is merged into the snapshot outside the edits (#460): [`SceneStore::merge_due`]
//! does it for a project that has been quiet. Only a log at its cap is merged by an edit.
//!
//! The projection is worked out from what the document reports as changed (#424). It is built in
//! full, and compared with every stored row, on the first write after a load.

use crate::scene::{
    add_legacy, edit, ensure_repo_doc,
    index::{Index, Part, Touched},
    layout, only_scene_roots, prepare_doc, project as project_rows, Created, LegacyBoard,
    LegacyElement, LegacyJournalEntry, LinkRow, SceneRow,
};
use cboard_core::scene::{SceneError, SceneOp};
use cboard_storage::{Db, DbError};
use loro::{ExportMode, LoroDoc, Subscription};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Oplog entries folded into the snapshot once this many accumulate.
pub const COMPACT_AFTER: i64 = 1000;

/// A log this many times [`COMPACT_AFTER`] long is merged by the edit that reaches it, so that it
/// cannot grow without end when no quiet time comes.
const CAP_FACTOR: i64 = 4;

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

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What a write does to the projection tables.
enum Changed {
    All(Vec<SceneRow>, Vec<LinkRow>),
    Part(Part),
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
    last_used: Instant,
    /// What the stored rows were built from; `None` until the first write.
    index: Option<Index>,
    /// What changed since a write began, filled by the document's events.
    touched: Arc<Mutex<Touched>>,
    _events: Subscription,
}

type Slot = Arc<tokio::sync::Mutex<Option<Loaded>>>;

/// A merged snapshot that is not stored yet.
#[doc(hidden)]
pub struct Merge {
    project: String,
    /// The stored bytes that `snapshot` was built from.
    from: StoredBytes,
    snapshot: Vec<u8>,
}

/// A scene on its way out of memory.
pub struct IdleScene(#[allow(dead_code)] Loaded);

/// The older rows are matched by the `legacy_id` that `add_legacy` gives their nodes. A project with
/// a deleted import is found every time, because only its document knows of the deletion. One that is still being imported is left out.
const CATCH_UP_SQL: &str = "
SELECT p.id FROM projects p
 WHERE p.id NOT IN (SELECT project_id FROM project_delete_guard) AND (EXISTS (
         SELECT 1 FROM whiteboards w WHERE w.project_id = p.id AND (
           NOT EXISTS (SELECT 1 FROM scene_nodes n
                        WHERE n.project_id = p.id AND n.legacy_id = 'whiteboard:' || w.id)
           OR EXISTS (SELECT 1 FROM whiteboard_elements e
                       WHERE e.board_id = w.id AND e.is_deleted = 0
                         AND NOT EXISTS (
                           SELECT 1 FROM scene_nodes n
                            WHERE n.project_id = p.id
                              AND n.legacy_id = 'whiteboard_element:' || w.id || '/' || e.element_id))))
    OR EXISTS (
         SELECT 1 FROM journal_entries j
          WHERE j.project_id = p.id
            AND NOT EXISTS (SELECT 1 FROM scene_nodes n
                             WHERE n.project_id = p.id AND n.legacy_id = 'journal:' || j.id)))
 ORDER BY p.id";

pub struct SceneStore {
    db: Arc<Db>,
    slots: Mutex<HashMap<String, Slot>>,
    compact_after: i64,
    /// Projects whose log is to be merged, with the time of their last edit.
    unmerged: Mutex<HashMap<String, Instant>>,
    fault: Mutex<Option<Fault>>,
    /// Projections built in full so far (lets tests see that a small write does not build one).
    full_projections: AtomicU64,
    /// Remote imports rejected so far (lets tests wait for a rejection instead of sleeping).
    rejected_remote: AtomicU64,
    /// The number of each project's last stored write, and the next one to give out. In memory
    /// only: see [`SceneStore::revision`].
    revisions: Mutex<HashMap<String, u64>>,
    next_revision: AtomicU64,
}

/// Result of one committed write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteOutcome {
    pub created: Vec<Created>,
    /// Loro update bytes this write added (empty when nothing changed).
    pub update: Vec<u8>,
    /// The project's number after this write, and right before it (the same when nothing
    /// changed). See [`SceneStore::revision`].
    pub revision: u64,
    pub previous_revision: u64,
}

/// The stored bytes of a scene, copied out so that the import holds no connection.
#[derive(Clone)]
struct StoredBytes {
    /// Snapshot and peer of `project_crdt_state`.
    state: Option<(Vec<u8>, i64)>,
    /// The oplog in order of `seq`.
    oplog: Vec<(i64, Vec<u8>)>,
}

/// Two selects: `conn` is in a transaction, or is the writer, so that both see the same state.
fn read_stored(conn: &Connection, project: &str) -> Result<StoredBytes, SceneError> {
    let state: Option<(Vec<u8>, i64)> = conn
        .query_row(
            "SELECT snapshot, peer_id FROM project_crdt_state WHERE project_id = ?1",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(storage)?;
    let mut st = conn
        .prepare(
            "SELECT seq, update_blob FROM project_crdt_oplog WHERE project_id = ?1 ORDER BY seq",
        )
        .map_err(storage)?;
    let oplog = st
        .query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)?;
    Ok(StoredBytes { state, oplog })
}

fn load(stored: StoredBytes) -> Result<Loaded, SceneError> {
    let StoredBytes { state: row, oplog } = stored;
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
    let mut last_seq = 0;
    for (seq, blob) in oplog {
        doc.import(&blob).map_err(|e| storage(format!("{e:?}")))?;
        last_seq = seq;
    }
    let touched: Arc<Mutex<Touched>> = Arc::default();
    let events = Arc::clone(&touched);
    let _events = doc.subscribe_root(Arc::new(move |event| {
        events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .note(&event);
    }));
    Ok(Loaded {
        doc,
        peer,
        persisted,
        last_seq,
        last_used: Instant::now(),
        index: None,
        touched,
        _events,
    })
}

/// The stored scene of a project, read on `conn`; None when it has none.
pub fn stored_doc(conn: &Connection, project: &str) -> Result<Option<LoroDoc>, SceneError> {
    let loaded = load(read_stored(conn, project)?)?;
    Ok((loaded.persisted || loaded.last_seq > 0).then_some(loaded.doc))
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
            None => insert_row(conn, project, r)?,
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
    for l in links {
        insert_link(conn, project, l)?;
    }
    Ok(())
}

/// Writes a scene row that is not there yet.
pub fn insert_row(conn: &Connection, project: &str, r: &SceneRow) -> Result<(), SceneError> {
    conn.prepare_cached(
        "INSERT INTO scene_nodes(project_id, node_id, parent_id, kind, position, depth, title, text, meta, legacy_id, valid)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )
    .map_err(storage)?
    .execute(params![
        project,
        r.node_id,
        r.parent_id,
        r.kind,
        r.position,
        r.depth,
        r.title,
        r.text,
        r.meta.to_string(),
        r.legacy_id,
        r.valid as i64
    ])
    .map_err(storage)?;
    Ok(())
}

/// Writes a link, once the scene rows and the graph are there: they decide its `target_layer`.
pub fn insert_link(conn: &Connection, project: &str, l: &LinkRow) -> Result<(), SceneError> {
    conn.prepare_cached(
        "INSERT OR IGNORE INTO scene_links(project_id, source_node_id, link_kind, target, target_layer)
         VALUES (?1, ?2, ?3, ?4,
           CASE WHEN EXISTS (SELECT 1 FROM graph_node_heads WHERE project_id = ?1 AND id = ?4) THEN 'graph'
                WHEN EXISTS (SELECT 1 FROM scene_nodes WHERE project_id = ?1 AND node_id = ?4 AND valid = 1) THEN 'scene'
                ELSE 'unknown' END)",
    )
    .map_err(storage)?
    .execute(params![project, l.source, l.kind.as_str(), l.target])
    .map_err(storage)?;
    Ok(())
}

/// Writes the rows and links one write changed. A row whose content turns out the same is left
/// alone. Every link's `target_layer` is checked again, because its target may have been added to
/// or removed from the scene or the graph since.
fn write_part(conn: &Connection, project: &str, part: &Part) -> Result<(), SceneError> {
    let mut put = conn
        .prepare_cached(
            "INSERT INTO scene_nodes(project_id, node_id, parent_id, kind, position, depth, title, text, meta, legacy_id, valid)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(project_id, node_id) DO UPDATE SET
               parent_id = excluded.parent_id, kind = excluded.kind, position = excluded.position,
               depth = excluded.depth, title = excluded.title, text = excluded.text,
               meta = excluded.meta, legacy_id = excluded.legacy_id, valid = excluded.valid
             WHERE parent_id IS NOT excluded.parent_id OR kind <> excluded.kind
                OR position <> excluded.position OR depth <> excluded.depth
                OR title <> excluded.title OR text <> excluded.text OR meta <> excluded.meta
                OR legacy_id IS NOT excluded.legacy_id OR valid <> excluded.valid",
        )
        .map_err(storage)?;
    for r in &part.rows {
        put.execute(params![
            project,
            r.node_id,
            r.parent_id,
            r.kind,
            r.position,
            r.depth,
            r.title,
            r.text,
            r.meta.to_string(),
            r.legacy_id,
            r.valid as i64
        ])
        .map_err(storage)?;
    }
    let mut place = conn
        .prepare_cached(
            "UPDATE scene_nodes SET parent_id = ?3, position = ?4, depth = ?5, valid = ?6
              WHERE project_id = ?1 AND node_id = ?2",
        )
        .map_err(storage)?;
    for p in &part.places {
        place
            .execute(params![
                project,
                p.node_id,
                p.parent_id,
                p.position,
                p.depth,
                p.valid as i64
            ])
            .map_err(storage)?;
    }
    let mut unlink = conn
        .prepare_cached("DELETE FROM scene_links WHERE project_id = ?1 AND source_node_id = ?2")
        .map_err(storage)?;
    let mut del = conn
        .prepare_cached("DELETE FROM scene_nodes WHERE project_id = ?1 AND node_id = ?2")
        .map_err(storage)?;
    for gone in &part.gone {
        del.execute(params![project, gone]).map_err(storage)?;
        unlink.execute(params![project, gone]).map_err(storage)?;
    }
    let mut link = conn
        .prepare_cached(
            "INSERT INTO scene_links(project_id, source_node_id, link_kind, target, target_layer)
             VALUES (?1, ?2, ?3, ?4, 'unknown')",
        )
        .map_err(storage)?;
    for (source, links) in &part.links {
        unlink.execute(params![project, source]).map_err(storage)?;
        for (kind, target) in links {
            link.execute(params![project, source, kind.as_str(), target])
                .map_err(storage)?;
        }
    }
    conn.prepare_cached(
        "WITH now(id, layer) AS MATERIALIZED (
           SELECT rowid, CASE
                    WHEN EXISTS (SELECT 1 FROM graph_node_heads WHERE project_id = ?1 AND id = target) THEN 'graph'
                    WHEN EXISTS (SELECT 1 FROM scene_nodes WHERE project_id = ?1 AND node_id = target AND valid = 1) THEN 'scene'
                    ELSE 'unknown' END
             FROM scene_links WHERE project_id = ?1)
         UPDATE scene_links SET target_layer = now.layer FROM now
          WHERE scene_links.rowid = now.id AND target_layer <> now.layer",
    )
    .and_then(|mut st| st.execute([project]))
    .map_err(storage)?;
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
            unmerged: Mutex::new(HashMap::new()),
            fault: Mutex::new(None),
            full_projections: AtomicU64::new(0),
            rejected_remote: AtomicU64::new(0),
            revisions: Mutex::new(HashMap::new()),
            // A new process starts past every number of the one before it (below 2^53, so that
            // JSON keeps it exact).
            next_revision: AtomicU64::new(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64)
                    * 1000,
            ),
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
        guard: &'a mut Option<Loaded>,
        project: &str,
    ) -> Result<&'a mut Loaded, SceneError> {
        if guard.is_none() {
            // INV: every write of this project's stored scene holds its slot lock, as the caller
            // does, so nothing can be stored between this read and the first edit.
            *guard = Some(load(self.stored_bytes(project)?)?);
        }
        let loaded = guard.as_mut().expect("loaded above");
        loaded.last_used = Instant::now();
        Ok(loaded)
    }

    /// Read on a read-only connection, so that a load does not keep writes waiting.
    fn stored_bytes(&self, project: &str) -> Result<StoredBytes, SceneError> {
        match self.db.reader() {
            Ok(conn) => {
                let tx = conn.unchecked_transaction().map_err(storage)?;
                read_stored(&tx, project)
            }
            // A database in memory has the writer only.
            Err(DbError::Setup(_)) => read_stored(&self.db.writer(), project),
            Err(e) => Err(storage(e)),
        }
    }

    /// A number that stands for what is stored of the project: it grows with every stored
    /// write and never comes back. Taken before a read, it is never newer than what was read.
    pub fn revision(&self, project: &str) -> u64 {
        *lock(&self.revisions)
            .entry(project.to_ascii_lowercase())
            .or_insert_with(|| self.next_revision.fetch_add(1, Ordering::Relaxed))
    }

    /// Call under the project's lock, after its write is committed.
    fn bump(&self, project: &str) -> u64 {
        let next = self.next_revision.fetch_add(1, Ordering::Relaxed);
        lock(&self.revisions).insert(project.to_ascii_lowercase(), next);
        next
    }

    /// Drops the document of a deleted project: its id can come back with an imported file.
    pub fn forget(&self, project: &str) {
        lock(&self.slots).remove(&project.to_ascii_lowercase());
        lock(&self.revisions).remove(&project.to_ascii_lowercase());
        lock(&self.unmerged).remove(&project.to_ascii_lowercase());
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
        self.mutate(project, origin, |doc| edit(doc, ops)).await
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
            Ok(Vec::new())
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
        let slot = self.slot(project);
        let mut guard = slot.lock().await;
        let out = blocking(|| {
            // Loro keeps a change whose history is missing until that history comes. It is not in
            // SQLite, it can make every later local write fail, and its names can make every later
            // import look foreign. A document that may hold one is loaded again.
            let mut keep = false;
            let out = self.mutate_loaded(&mut guard, project, Origin::Remote, |doc| {
                let before = doc.state_frontiers();
                let status = doc.import(bytes).map_err(|e| storage(format!("{e:?}")))?;
                if !only_scene_roots(doc) {
                    return Err(storage("remote update is not a scene document"));
                }
                layout::settle(doc, &before)?;
                keep = status.pending.is_none();
                Ok(Vec::new())
            });
            if !keep {
                *guard = None;
            }
            out
        });
        drop(guard);
        if out.is_err() {
            self.rejected_remote.fetch_add(1, Ordering::Relaxed);
        }
        out
    }

    /// The projects with whiteboard or journal rows that their scene does not have.
    pub fn projects_to_catch_up(&self) -> Result<Vec<String>, SceneError> {
        let conn = self.db.writer();
        let mut st = conn.prepare(CATCH_UP_SQL).map_err(storage)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(storage)?;
        rows.collect::<Result<_, _>>().map_err(storage)
    }

    /// Takes the scenes that nobody used for `idle` out of memory, except the one of `keep`. The
    /// caller drops them, which takes a while for a large one.
    pub fn take_idle(&self, idle: Duration, keep: Option<&str>) -> Vec<IdleScene> {
        let mut slots = lock(&self.slots);
        let mut freed = Vec::new();
        slots.retain(|project, slot| {
            if keep.is_some_and(|k| k.eq_ignore_ascii_case(project)) {
                return true;
            }
            // INV: a slot is only handed out under the `slots` lock, so nobody can be about to use
            // one whose only holder is this map. A project never has two documents in memory.
            let Some(loaded) = Arc::get_mut(slot).map(|s| s.get_mut()) else {
                return true;
            };
            if loaded
                .as_ref()
                .is_some_and(|l| l.last_used.elapsed() < idle)
            {
                return true;
            }
            freed.extend(loaded.take().map(IdleScene));
            false
        });
        freed
    }

    /// Merges the long logs of the projects that had no edit for `quiet`. Returns how many. It
    /// takes long, but holds up writes only while it stores a result. A project that fails is
    /// tried again after its next edit.
    pub fn merge_due(&self, quiet: Duration) -> Result<usize, SceneError> {
        let mut due = Vec::new();
        lock(&self.unmerged).retain(|project, edited| {
            let wait = edited.elapsed() < quiet;
            if !wait {
                due.push(project.clone());
            }
            wait
        });
        let (mut merged, mut failed) = (0, Ok(()));
        for project in due {
            let done = self.prepare_merge(&project).and_then(|m| match m {
                Some(m) => self.commit_merge(m),
                None => Ok(false),
            });
            match done {
                Ok(done) => merged += usize::from(done),
                Err(e) => failed = Err(e),
            }
        }
        failed.map(|()| merged)
    }

    /// Builds the merged snapshot from what is stored, without the project's lock: edits go on.
    /// None when the log is short.
    #[doc(hidden)]
    pub fn prepare_merge(&self, project: &str) -> Result<Option<Merge>, SceneError> {
        let from = self.stored_bytes(project)?;
        if from.state.is_none() || (from.oplog.len() as i64) < self.compact_after {
            return Ok(None);
        }
        let snapshot = load(from.clone())?
            .doc
            .export(ExportMode::Snapshot)
            .map_err(|e| storage(format!("{e:?}")))?;
        Ok(Some(Merge {
            project: project.to_owned(),
            from,
            snapshot,
        }))
    }

    /// Stores a merged snapshot and drops the rows it holds; later rows stay. False when what it
    /// was built from is no longer stored.
    #[doc(hidden)]
    pub fn commit_merge(&self, merge: Merge) -> Result<bool, SceneError> {
        let fault = *lock(&self.fault);
        let Merge {
            project,
            from,
            snapshot,
        } = merge;
        let Some(&(covered, _)) = from.oplog.last() else {
            return Ok(false);
        };
        self.db
            .write(|conn| -> Result<bool, TxError> {
                // INV: the rows dropped here are exactly those the snapshot holds. The numbers
                // alone do not say so: they start again after a merge and a load, and a restore
                // can bring back the same snapshot with other rows. So the bytes are compared.
                let now = read_stored(conn, &project)?;
                if now.state != from.state || !now.oplog.starts_with(&from.oplog) {
                    return Ok(false);
                }
                // `updated_at` stays the time of the last edit that the snapshot holds.
                conn.execute(
                    "UPDATE project_crdt_state SET snapshot = ?2, updated_at = (SELECT max(created_at)
                       FROM project_crdt_oplog WHERE project_id = ?1 AND seq <= ?3)
                      WHERE project_id = ?1",
                    params![project, snapshot, covered],
                )?;
                if fault == Some(Fault::MidCompaction) {
                    return Err(TxError(storage("injected fault mid compaction")));
                }
                conn.execute(
                    "DELETE FROM project_crdt_oplog WHERE project_id = ?1 AND seq <= ?2",
                    params![project, covered],
                )?;
                Ok(true)
            })
            .map_err(|e| e.0)
    }

    #[doc(hidden)]
    pub fn loaded_projects(&self) -> usize {
        let mut slots = lock(&self.slots);
        let loaded = |s: &mut Slot| Arc::get_mut(s).is_none_or(|s| s.get_mut().is_some());
        slots.values_mut().map(loaded).filter(|l| *l).count()
    }

    #[doc(hidden)]
    pub fn full_projections(&self) -> u64 {
        self.full_projections.load(Ordering::Relaxed)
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
            Ok(Vec::new())
        })
        .await?;
        Ok(added)
    }

    async fn mutate(
        &self,
        project: &str,
        origin: Origin,
        change: impl FnOnce(&LoroDoc) -> Result<Vec<Created>, SceneError>,
    ) -> Result<WriteOutcome, SceneError> {
        let slot = self.slot(project);
        let mut guard = slot.lock().await;
        blocking(|| self.mutate_loaded(&mut guard, project, origin, change))
    }

    fn mutate_loaded(
        &self,
        guard: &mut Option<Loaded>,
        project: &str,
        origin: Origin,
        change: impl FnOnce(&LoroDoc) -> Result<Vec<Created>, SceneError>,
    ) -> Result<WriteOutcome, SceneError> {
        self.ensure_loaded(guard, project)?;
        let previous_revision = self.revision(project);
        // INV: the slot is empty while the document is ahead of SQLite, so an error or a panic
        // below leaves nothing behind that was not stored.
        let mut loaded = guard.take().expect("loaded above");
        let before = loaded.doc.oplog_vv();
        *lock(&loaded.touched) = Touched::default();
        let created = match change(&loaded.doc) {
            Ok(created) => created,
            Err(e) => {
                let doc = &loaded.doc;
                if doc.get_pending_txn_len() == 0 && doc.oplog_vv() == before {
                    *guard = Some(loaded);
                }
                return Err(e);
            }
        };
        loaded.doc.commit();
        if loaded.doc.oplog_vv() == before {
            *guard = Some(loaded);
            return Ok(WriteOutcome {
                created,
                update: Vec::new(),
                revision: previous_revision,
                previous_revision,
            });
        }
        let changed = self.project_change(&mut loaded)?;
        loaded.doc.commit();
        let update = loaded
            .doc
            .export(ExportMode::updates(&before))
            .map_err(|e| storage(format!("{e:?}")))?;
        loaded.last_seq = self.store(&loaded, project, origin, &update, &changed)?;
        loaded.persisted = true;
        *guard = Some(loaded);
        Ok(WriteOutcome {
            created,
            update,
            revision: self.bump(project),
            previous_revision,
        })
    }

    /// Works out the rows the change reached and brings the backlinks of the document up to date.
    fn project_change(&self, loaded: &mut Loaded) -> Result<Changed, SceneError> {
        let doc = &loaded.doc;
        let touched = std::mem::take(&mut *lock(&loaded.touched));
        if let Some(mut index) = loaded.index.take() {
            if let Some(part) = index.update(doc, &touched) {
                index.write_backlinks(doc, &part, &touched)?;
                loaded.index = Some(index);
                return Ok(Changed::Part(part));
            }
        }
        self.full_projections.fetch_add(1, Ordering::Relaxed);
        let (index, rows, links) = Index::build(doc);
        index.write_all_backlinks(doc)?;
        loaded.index = Some(index);
        Ok(Changed::All(rows, links))
    }

    /// Commits the update and the rows it changed. Returns the new last oplog entry.
    fn store(
        &self,
        loaded: &Loaded,
        project: &str,
        origin: Origin,
        update: &[u8],
        changed: &Changed,
    ) -> Result<i64, SceneError> {
        let fault = *self.fault.lock().unwrap_or_else(|p| p.into_inner());
        let doc = &loaded.doc;
        let seq = loaded.last_seq + 1;
        let mut long = false;
        let next = self.db
            .write(|conn| -> Result<i64, TxError> {
            let mut next = seq;
            if !loaded.persisted {
                // First write: the snapshot is the whole document; no oplog yet.
                let snap = doc.export(ExportMode::Snapshot).map_err(|e| storage(format!("{e:?}")))?;
                conn.execute(
                    "INSERT INTO project_crdt_state(project_id, snapshot, peer_id) VALUES (?1, ?2, ?3)",
                    params![project, snap, loaded.peer as i64],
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
                let first: i64 = conn.query_row(
                    "SELECT min(seq) FROM project_crdt_oplog WHERE project_id = ?1",
                    [project],
                    |r| r.get(0),
                )?;
                let rows = seq - first + 1;
                long = rows >= self.compact_after;
                if rows >= self.compact_after.saturating_mul(CAP_FACTOR) {
                    long = false;
                    let snap = doc.export(ExportMode::Snapshot).map_err(|e| storage(format!("{e:?}")))?;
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
            match changed {
                Changed::All(rows, links) => write_rows(conn, project, rows, links)?,
                Changed::Part(part) => write_part(conn, project, part)?,
            }
            Ok(next)
        })
            .map_err(|e| e.0)?;
        if long {
            lock(&self.unmerged).insert(project.to_ascii_lowercase(), Instant::now());
        }
        Ok(next)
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
