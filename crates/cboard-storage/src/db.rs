//! Connection policy (spec section 3): one writer connection behind a mutex, WAL, foreign keys
//! on, `busy_timeout=5000`; readers are separate `query_only` connections.

use crate::in_use;
use cboard_core::{
    error::DbCode,
    text::{norm_title, Probe},
};
use rusqlite::{functions::FunctionFlags, Connection, OpenFlags};
use std::{
    fs::File,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

/// SQLite must be at least this version (FTS5 `contentless_delete`, `json_group_array ORDER BY`).
pub const MIN_SQLITE_VERSION: i32 = 3_044_000;

/// Maximum number of idle read-only connections retained in a [`Db`] reader pool.
const MAX_IDLE_READERS: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// A trigger or CHECK raised a message with a `CBnnn:` prefix.
    #[error("{}: {message}", code.as_str())]
    Coded { code: DbCode, message: String },
    #[error("sqlite: {0}")]
    Sqlite(rusqlite::Error),
    #[error("{0}")]
    Setup(String),
    /// The database file itself is broken.
    #[error("the database is damaged: {0}")]
    Damaged(String),
}

impl DbError {
    /// A rule violation with a `CBnnn` code, as a database trigger or PL/pgSQL function raised it.
    pub fn coded(code: DbCode, message: impl Into<String>) -> Self {
        Self::Coded {
            code,
            message: message.into(),
        }
    }
}

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        if let rusqlite::Error::SqliteFailure(_, Some(msg)) = &e {
            if let Some((code, rest)) = DbCode::parse_message(msg) {
                return Self::Coded {
                    code,
                    message: rest.to_owned(),
                };
            }
        }
        Self::Sqlite(e)
    }
}

pub struct Db {
    path: Option<PathBuf>,
    // Declared before `writer` so idle readers close before the writer closes.
    readers: Mutex<Vec<Connection>>,
    writer: Mutex<Connection>,
    /// Keeps a restore out. Last, so it is let go after the connections close.
    _in_use: Option<File>,
}

impl Drop for Db {
    fn drop(&mut self) {
        // Explicitly clear idle readers before `writer` drops so SQLite's final
        // `sqlite3WalClose` checkpoint always runs on the write-capable writer.
        match self.readers.lock() {
            Ok(mut pool) => pool.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
    }
}

/// A checked-out read-only connection from [`Db::reader`]. Returned to the idle LIFO pool on drop
/// unless the thread is unwinding, a transaction was left open, or the pool is at capacity.
pub struct PooledReader<'a> {
    db: &'a Db,
    conn: Option<Connection>,
}

impl std::fmt::Debug for PooledReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PooledReader")
            .field("conn", &self.conn)
            .finish()
    }
}

impl Deref for PooledReader<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.conn
            .as_ref()
            .expect("PooledReader holds a Connection until Drop")
    }
}

impl Drop for PooledReader<'_> {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else {
            return;
        };
        if std::thread::panicking() || !conn.is_autocommit() {
            drop(conn);
            return;
        }
        if let Ok(mut pool) = self.db.readers.lock() {
            if pool.len() < MAX_IDLE_READERS {
                pool.push(conn);
                return;
            }
        }
        drop(conn);
    }
}

impl Db {
    /// Opens (creating if absent) the database file. The caller makes sure the directory exists.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, DbError> {
        let path = path.into();
        let in_use = in_use::shared(&path)?;
        crate::restore::settle_log(&path)
            .map_err(|e| DbError::Setup(format!("cannot put a WAL file back: {e}")))?;
        let conn = Connection::open(&path)?;
        Self::setup(&conn, true)?;
        Ok(Self {
            path: Some(path),
            readers: Mutex::new(Vec::new()),
            writer: Mutex::new(conn),
            _in_use: in_use,
        })
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::setup(&conn, false)?;
        Ok(Self {
            path: None,
            readers: Mutex::new(Vec::new()),
            writer: Mutex::new(conn),
            _in_use: None,
        })
    }

    fn check_version_and_busy_timeout(conn: &Connection) -> Result<(), DbError> {
        if rusqlite::version_number() < MIN_SQLITE_VERSION {
            return Err(DbError::Setup(format!(
                "SQLite {} is too old, need >= 3.44",
                rusqlite::version()
            )));
        }
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        Ok(())
    }

    pub(crate) fn register_functions(conn: &Connection) -> Result<(), DbError> {
        let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
        conn.create_scalar_function("similarity", 2, flags, |ctx| {
            let a = ctx.get_raw(0).as_str_or_null()?;
            // SQLite keeps this between rows for as long as the second argument is constant.
            let probe =
                ctx.get_or_create_aux(1, |b| b.as_str_or_null().map(|b| b.map(Probe::new)))?;
            Ok(a.zip(probe.as_ref().as_ref())
                .map(|(a, probe)| probe.similarity(a)))
        })?;
        conn.create_scalar_function("norm_title", 1, flags, |ctx| {
            Ok(ctx.get_raw(0).as_str_or_null()?.map(norm_title))
        })?;
        // Query-only helper for the document-citation visibility rule: JSON array of the lower-cased
        // node ids cited as `[[cite:<uuid>]]` in a page body.
        conn.create_scalar_function("cite_ids", 1, flags, |ctx| {
            Ok(ctx.get_raw(0).as_str_or_null()?.map(|b| {
                serde_json::Value::from(cboard_core::graph::documents::parse_citations(b).0)
                    .to_string()
            }))
        })?;
        // Query-only helper for ranking and path lookup: 1 when the node `properties` hold a
        // well-formed dead end that covers the path (any dead end for a NULL path), else 0.
        conn.create_scalar_function("dead_end", 2, flags, |ctx| {
            let (properties, path) = (ctx.get_raw(0), ctx.get_raw(1));
            let tag = properties
                .as_str_or_null()?
                .and_then(|p| serde_json::from_str(p).ok())
                .and_then(|p| cboard_core::graph::dead_end::parse(&p).ok().flatten());
            let path = path.as_str_or_null()?;
            Ok(tag.is_some_and(|d| path.is_none_or(|p| d.covers(p))))
        })?;
        Ok(())
    }

    fn setup(conn: &Connection, wal: bool) -> Result<(), DbError> {
        Self::check_version_and_busy_timeout(conn)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        if wal {
            conn.pragma_update(None, "journal_mode", "WAL")?;
        }
        Self::register_functions(conn)?;
        Ok(())
    }

    fn setup_reader(conn: &Connection) -> Result<(), DbError> {
        Self::check_version_and_busy_timeout(conn)?;
        Self::register_functions(conn)?;
        conn.pragma_update(None, "query_only", "ON")?;
        Ok(())
    }

    /// A second connection for rows whose references are checked later (see `staged`). The caller
    /// also holds `writer` while it writes, and checkpoints itself.
    pub(crate) fn staging_connection(&self) -> Result<Connection, DbError> {
        let path = self
            .path
            .as_deref()
            .ok_or_else(|| DbError::Setup("a project cannot be staged in memory".into()))?;
        let conn = Connection::open(path)?;
        Self::setup(&conn, true)?;
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        conn.pragma_update(None, "wal_autocheckpoint", 0)?;
        Ok(conn)
    }

    /// The database file; None in memory.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The single writer connection. Use `BEGIN IMMEDIATE` for writes.
    pub fn writer(&self) -> MutexGuard<'_, Connection> {
        self.writer.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runs `f` in one `BEGIN IMMEDIATE` transaction on the writer: committed when it returns `Ok`,
    /// rolled back otherwise. Replaces SERIALIZABLE, advisory locks and `FOR UPDATE`.
    pub fn write<T, E: From<rusqlite::Error>>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, E>,
    ) -> Result<T, E> {
        let conn = self.writer();
        conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(&conn) {
            Ok(v) => match conn.execute_batch("COMMIT") {
                Ok(()) => Ok(v),
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    Err(e.into())
                }
            },
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// A read-only connection, reused from a bounded idle LIFO pool.
    pub fn reader(&self) -> Result<PooledReader<'_>, DbError> {
        let path: &Path = self
            .path
            .as_deref()
            .ok_or_else(|| DbError::Setup("in-memory databases have no separate reader".into()))?;
        let cached = if let Ok(mut pool) = self.readers.lock() {
            pool.pop()
        } else {
            None
        };
        let conn = match cached {
            Some(conn) => conn,
            None => {
                let conn = Connection::open_with_flags(
                    path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                Self::setup_reader(&conn)?;
                conn
            }
        };
        Ok(PooledReader {
            db: self,
            conn: Some(conn),
        })
    }

    #[cfg(test)]
    fn open_reader_unpooled(&self) -> Result<Connection, DbError> {
        let path: &Path = self
            .path
            .as_deref()
            .ok_or_else(|| DbError::Setup("in-memory databases have no separate reader".into()))?;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::setup(&conn, false)?;
        conn.pragma_update(None, "query_only", "ON")?;
        Ok(conn)
    }

    #[cfg(test)]
    fn idle_reader_count(&self) -> usize {
        self.readers
            .lock()
            .map(|pool| pool.len())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cboard_core::text::similarity;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::Barrier;

    fn open_temp_db() -> (tempfile::TempDir, PathBuf, Db) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let db = Db::open(&path).unwrap();
        (dir, path, db)
    }

    fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
        let mut os = db_path.as_os_str().to_os_string();
        os.push(suffix);
        PathBuf::from(os)
    }

    fn assert_read_only_err(res: Result<usize, rusqlite::Error>, op: &str) {
        match res {
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::ReadOnly => {}
            other => panic!("{op}: expected SQLITE_READONLY error, got {other:?}"),
        }
    }

    fn wal_checkpoint_truncate(db: &Db) -> (i64, i64, i64) {
        db.writer()
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
    }

    #[test]
    fn similarity_in_sql_with_a_constant_or_varying_second_argument() {
        let (_dir, _path, db) = open_temp_db();
        let conn = Connection::open_in_memory().unwrap();
        Db::register_functions(&conn).unwrap();
        drop(db);
        conn.execute_batch(
            "CREATE TABLE p(a TEXT, b TEXT);
             INSERT INTO p VALUES ('alpha beta','alpha'), ('alpha beta','gamma'),
               ('gamma ray','gamma'), ('x',NULL), (NULL,'x'), ('delta','delta'),
               ('delta',''), ('', 'delta'), ('Delta','DELTA');",
        )
        .unwrap();
        type Row = (Option<String>, Option<String>, Option<f64>);
        let run = |sql: &str, text: Option<&str>| -> Vec<Row> {
            let mut stmt = conn.prepare(sql).unwrap();
            let params: &[&dyn rusqlite::ToSql] = if stmt.parameter_count() == 0 {
                &[]
            } else {
                &[&text]
            };
            let rows = stmt
                .query_map(params, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap();
            rows.map(Result::unwrap).collect()
        };
        let check = |rows: Vec<Row>| {
            assert_eq!(rows.len(), 9);
            for (a, b, got) in rows {
                let want = a.as_deref().zip(b.as_deref());
                let want = want.map(|(a, b)| similarity(a, b));
                assert_eq!(got, want, "{a:?} {b:?}");
            }
        };
        check(run("SELECT a, b, similarity(a, b) FROM p", None));
        check(run(
            "SELECT a, b, similarity(a, lower(b)) FROM p ORDER BY b",
            None,
        ));
        for text in [Some("alpha"), Some("GAMMA"), Some(""), None] {
            let sql = "SELECT a, ?1, similarity(a, lower(?1)) FROM p";
            let rows = run(sql, text);
            for (a, _, got) in rows {
                let want = a.as_deref().zip(text);
                let want = want.map(|(a, t)| similarity(a, &t.to_lowercase()));
                assert_eq!(got, want, "{a:?} {text:?}");
            }
        }
        // One prepared statement, rebound.
        let mut stmt = conn
            .prepare("SELECT similarity('alpha', lower(?1))")
            .unwrap();
        for (text, want) in [("ALPHA", 1.0), ("zzz", 0.0), ("alpha", 1.0)] {
            let got: f64 = stmt.query_row([text], |r| r.get(0)).unwrap();
            assert_eq!(got, want, "{text}");
        }
    }

    #[test]
    fn reader_is_read_only() {
        let (_dir, _path, db) = open_temp_db();
        db.writer()
            .execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, val TEXT NOT NULL);
                 INSERT INTO t (id, val) VALUES (1, 'initial');",
            )
            .unwrap();

        // Check both an initial checkout and a second checkout (covering future pool reuse).
        for checkout in 1..=2 {
            let r = db.reader().unwrap();
            let got: String = r
                .query_row("SELECT val FROM t WHERE id = 1", [], |row| row.get(0))
                .unwrap();
            assert_eq!(got, "initial");

            assert_read_only_err(
                r.execute("INSERT INTO t (id, val) VALUES (2, 'bad')", []),
                &format!("checkout {checkout} INSERT"),
            );
            assert_read_only_err(
                r.execute("UPDATE t SET val = 'mutated' WHERE id = 1", []),
                &format!("checkout {checkout} UPDATE"),
            );
            assert_read_only_err(
                r.execute("DELETE FROM t WHERE id = 1", []),
                &format!("checkout {checkout} DELETE"),
            );
            assert_read_only_err(
                r.execute("CREATE TABLE t2 (x INTEGER)", []),
                &format!("checkout {checkout} CREATE TABLE"),
            );
            drop(r);
        }

        // Confirm no mutation escaped to the database.
        let (count, val): (i64, String) = db
            .writer()
            .query_row("SELECT count(*), min(val) FROM t", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!((count, val.as_str()), (1, "initial"));
    }

    #[test]
    fn reader_wal_checkpoint_clean_after_normal_leaked_begin_and_panic() {
        let (_dir, _path, db) = open_temp_db();
        db.write(|c| {
            c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v INTEGER NOT NULL)")?;
            c.execute("INSERT INTO t (v) VALUES (1)", [])?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

        // (a) Normal read -> drop -> WAL checkpoint truncates cleanly.
        {
            let r = db.reader().unwrap();
            let count: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 1);
        }
        let (busy, log, checkpointed) = wal_checkpoint_truncate(&db);
        assert_eq!(busy, 0, "normal read left WAL checkpoint busy");
        assert!(log >= 0 && checkpointed >= 0 && log == checkpointed);

        // (b) Leaked BEGIN + SELECT without COMMIT/ROLLBACK -> drop -> WAL checkpoint clean.
        db.write(|c| c.execute("INSERT INTO t (v) VALUES (2)", []))
            .unwrap();
        {
            let r = db.reader().unwrap();
            r.execute_batch("BEGIN").unwrap();
            let count: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 2);
            // Advance WAL while reader holds a read-mark so any leaked transaction would pin WAL.
            db.write(|c| c.execute("INSERT INTO t (v) VALUES (3)", []))
                .unwrap();
            // Drop `r` without COMMIT or ROLLBACK.
        }
        let (busy, log, checkpointed) = wal_checkpoint_truncate(&db);
        assert_eq!(busy, 0, "leaked BEGIN pinned WAL read-mark");
        assert!(log >= 0 && checkpointed >= 0 && log == checkpointed);

        // (c) Caught panic while holding a reader inside an open BEGIN + SELECT.
        db.write(|c| c.execute("INSERT INTO t (v) VALUES (4)", []))
            .unwrap();
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let r = db.reader().unwrap();
            r.execute_batch("BEGIN").unwrap();
            let _: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            db.write(|c| c.execute("INSERT INTO t (v) VALUES (5)", []))
                .unwrap();
            panic!("boom");
        }));
        assert!(panicked.is_err(), "expected inner closure to panic");
        let (busy, log, checkpointed) = wal_checkpoint_truncate(&db);
        assert_eq!(busy, 0, "panicked reader pinned WAL read-mark");
        assert!(log >= 0 && checkpointed >= 0 && log == checkpointed);

        // Follow-up read sees all committed writes after recovery.
        let count: i64 = db
            .reader()
            .unwrap()
            .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 5);
    }

    #[test]
    fn db_drop_checkpoints_and_removes_wal_shm_on_windows() {
        let (dir, db_path, db) = open_temp_db();
        let wal_path = sidecar_path(&db_path, "-wal");
        let shm_path = sidecar_path(&db_path, "-shm");

        db.write(|c| {
            c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, body TEXT NOT NULL)")?;
            for i in 0..10 {
                c.execute("INSERT INTO t (body) VALUES (?1)", [format!("row-{i}")])?;
            }
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

        assert!(
            wal_path.exists(),
            "expected -wal file to exist while Db is open in WAL mode"
        );

        // Open several readers concurrently (to populate any future pool) and drop them.
        {
            let readers: Vec<_> = (0..4).map(|_| db.reader().unwrap()).collect();
            for r in &readers {
                let n: i64 = r
                    .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                    .unwrap();
                assert_eq!(n, 10);
            }
        }

        drop(db);

        assert!(
            !wal_path.exists(),
            "-wal file should be checkpointed and removed after drop(db)"
        );
        assert!(
            !shm_path.exists(),
            "-shm file should be removed after drop(db)"
        );
        assert!(db_path.exists(), "main database file should remain on disk");

        // Explicitly delete temp dir to catch lingering Windows file handles.
        dir.close()
            .expect("removing temp dir after drop(db) must succeed cleanly");
    }

    #[test]
    fn reader_sees_fresh_committed_writes_immediately() {
        let (_dir, _path, db) = open_temp_db();
        db.write(|c| {
            c.execute_batch("CREATE TABLE kv (k INTEGER PRIMARY KEY, v INTEGER NOT NULL)")?;
            c.execute("INSERT INTO kv (k, v) VALUES (1, 1)", [])?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

        {
            let r = db.reader().unwrap();
            let v: i64 = r
                .query_row("SELECT v FROM kv WHERE k = 1", [], |row| row.get(0))
                .unwrap();
            assert_eq!(v, 1);
        }

        for next_v in 2..=10_i64 {
            db.write(|c| c.execute("UPDATE kv SET v = ?1 WHERE k = 1", [next_v]))
                .unwrap();
            let r = db.reader().unwrap();
            let v: i64 = r
                .query_row("SELECT v FROM kv WHERE k = 1", [], |row| row.get(0))
                .unwrap();
            assert_eq!(
                v, next_v,
                "reader must immediately see committed write {next_v}"
            );
        }
    }

    #[test]
    fn reader_concurrency_udfs_schema_reload_and_in_memory_parity() {
        let (_dir, _path, db) = open_temp_db();
        db.write(|c| {
            c.execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, val TEXT NOT NULL);
                 INSERT INTO t (id, val) VALUES (1, 'hello');",
            )?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

        const THREADS: usize = 16;
        let barrier = Barrier::new(THREADS);
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..THREADS)
                .map(|_| {
                    s.spawn(|| {
                        barrier.wait();
                        let r = db.reader().unwrap();
                        let val: String = r
                            .query_row("SELECT val FROM t WHERE id = 1", [], |row| row.get(0))
                            .unwrap();
                        assert_eq!(val, "hello");

                        let sim: f64 = r
                            .query_row("SELECT similarity('abc', 'abc')", [], |row| row.get(0))
                            .unwrap();
                        assert_eq!(sim, 1.0);

                        let norm: String = r
                            .query_row("SELECT norm_title('  Hello  ')", [], |row| row.get(0))
                            .unwrap();
                        assert_eq!(norm, "hello");

                        let cites: String = r
                            .query_row(
                                "SELECT cite_ids('[[cite:019a4000-0000-7000-8000-000000000001]]')",
                                [],
                                |row| row.get(0),
                            )
                            .unwrap();
                        assert_eq!(cites, r#"["019a4000-0000-7000-8000-000000000001"]"#);
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
        });

        // Schema DDL via writer must be transparently visible to subsequent readers.
        db.writer()
            .execute_batch("ALTER TABLE t ADD COLUMN extra TEXT DEFAULT 'x'")
            .unwrap();
        for _ in 0..4 {
            let r = db.reader().unwrap();
            let extra: String = r
                .query_row("SELECT extra FROM t WHERE id = 1", [], |row| row.get(0))
                .unwrap();
            assert_eq!(extra, "x");
        }

        // In-memory Db has no separate reader.
        let mem = Db::open_in_memory().unwrap();
        assert!(
            matches!(mem.reader(), Err(DbError::Setup(_))),
            "in-memory Db::reader() must return Err(DbError::Setup(_))"
        );
    }

    fn sqlite_err_code<T>(res: Result<T, rusqlite::Error>) -> Option<rusqlite::ErrorCode> {
        match res {
            Err(rusqlite::Error::SqliteFailure(e, _)) => Some(e.code),
            _ => None,
        }
    }

    #[test]
    fn pooled_reader_matches_unpooled_oracle() {
        // In-memory error parity.
        let mem = Db::open_in_memory().unwrap();
        let pooled_mem_err = match mem.reader() {
            Err(DbError::Setup(msg)) => msg,
            other => panic!("expected Setup error from pooled reader, got {other:?}"),
        };
        let oracle_mem_err = match mem.open_reader_unpooled() {
            Err(DbError::Setup(msg)) => msg,
            other => panic!("expected Setup error from unpooled oracle, got {other:?}"),
        };
        assert_eq!(pooled_mem_err, oracle_mem_err);

        let (_dir, _path, db) = open_temp_db();
        db.write(|c| {
            c.execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, val TEXT NOT NULL);
                 INSERT INTO t (id, val) VALUES (1, 'v0');",
            )
        })
        .unwrap();

        // Warm the pool so subsequent `db.reader()` calls exercise pooled reuse.
        {
            let _warm = db.reader().unwrap();
        }
        assert_eq!(db.idle_reader_count(), 1);

        // (a) Read-only enforcement error codes match the unpooled oracle.
        let write_stmts = [
            "INSERT INTO t (id, val) VALUES (99, 'bad')",
            "UPDATE t SET val = 'bad' WHERE id = 1",
            "DELETE FROM t WHERE id = 1",
            "CREATE TABLE forbidden (x INTEGER)",
        ];
        {
            let pooled = db.reader().unwrap();
            let oracle = db.open_reader_unpooled().unwrap();
            for sql in write_stmts {
                let p_code = sqlite_err_code(pooled.execute(sql, []));
                let o_code = sqlite_err_code(oracle.execute(sql, []));
                assert_eq!(p_code, o_code, "mismatch on read-only stmt: {sql}");
                assert_eq!(p_code, Some(rusqlite::ErrorCode::ReadOnly), "{sql}");
            }
        }

        // (b) Snapshot visibility across interleaved writes matches the unpooled oracle.
        let fetch_all = |conn: &Connection| -> Vec<(i64, String)> {
            let mut stmt = conn.prepare("SELECT id, val FROM t ORDER BY id").unwrap();
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        for round in 1..=6_i64 {
            db.write(|c| {
                c.execute("UPDATE t SET val = ?1 WHERE id = 1", [format!("v{round}")])?;
                c.execute(
                    "INSERT INTO t (id, val) VALUES (?1, ?2)",
                    (round + 1, format!("row-{round}")),
                )?;
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();

            let pooled = db.reader().unwrap();
            let oracle = db.open_reader_unpooled().unwrap();
            assert_eq!(
                fetch_all(&pooled),
                fetch_all(&oracle),
                "snapshot mismatch on write round {round}"
            );
        }

        // (c) UDF outputs match across normal, NULL, empty, and edge inputs.
        {
            let pooled = db.reader().unwrap();
            let oracle = db.open_reader_unpooled().unwrap();

            let sim_cases: &[(Option<&str>, Option<&str>)] = &[
                (Some("abc"), Some("abc")),
                (Some("ab"), Some("abc")),
                (Some(""), Some("")),
                (Some("x"), Some("")),
                (Some("Hello, World!"), Some("hello world")),
                (None, Some("abc")),
                (Some("abc"), None),
                (None, None),
            ];
            for &(a, b) in sim_cases {
                let p: Option<f64> = pooled
                    .query_row("SELECT similarity(?1, ?2)", (a, b), |row| row.get(0))
                    .unwrap();
                let o: Option<f64> = oracle
                    .query_row("SELECT similarity(?1, ?2)", (a, b), |row| row.get(0))
                    .unwrap();
                assert_eq!(p, o, "similarity mismatch for ({a:?}, {b:?})");
            }

            let norm_cases: &[Option<&str>] = &[
                Some("  Hello  "),
                Some("  \u{FF28}ello \t\n World  "),
                Some(""),
                Some("   \t  "),
                None,
            ];
            for &input in norm_cases {
                let p: Option<String> = pooled
                    .query_row("SELECT norm_title(?1)", [input], |row| row.get(0))
                    .unwrap();
                let o: Option<String> = oracle
                    .query_row("SELECT norm_title(?1)", [input], |row| row.get(0))
                    .unwrap();
                assert_eq!(p, o, "norm_title mismatch for {input:?}");
            }

            let cite_cases: &[Option<&str>] = &[
                Some("[[cite:019a4000-0000-7000-8000-000000000001]]"),
                Some(
                    "x [[cite:019A4000-0000-7000-8000-000000000001]] y [[cite:019a4000-0000-7000-8000-000000000001]] z [[cite:not-a-uuid]] [[cite:]]",
                ),
                Some(""),
                Some("plain prose with no citations"),
                None,
            ];
            for &input in cite_cases {
                let p: Option<String> = pooled
                    .query_row("SELECT cite_ids(?1)", [input], |row| row.get(0))
                    .unwrap();
                let o: Option<String> = oracle
                    .query_row("SELECT cite_ids(?1)", [input], |row| row.get(0))
                    .unwrap();
                assert_eq!(p, o, "cite_ids mismatch for {input:?}");
            }
        }

        // (d) DDL schema changes (ALTER TABLE, CREATE TABLE, DROP TABLE) match the oracle.
        db.writer()
            .execute_batch("ALTER TABLE t ADD COLUMN extra TEXT NOT NULL DEFAULT 'x'")
            .unwrap();
        {
            let pooled = db.reader().unwrap();
            let oracle = db.open_reader_unpooled().unwrap();
            let p: String = pooled
                .query_row("SELECT extra FROM t WHERE id = 1", [], |row| row.get(0))
                .unwrap();
            let o: String = oracle
                .query_row("SELECT extra FROM t WHERE id = 1", [], |row| row.get(0))
                .unwrap();
            assert_eq!(p, o);
            assert_eq!(p, "x");
        }

        db.writer()
            .execute_batch(
                "CREATE TABLE t2 (k INTEGER PRIMARY KEY, label TEXT NOT NULL);
                 INSERT INTO t2 (k, label) VALUES (42, 'created');",
            )
            .unwrap();
        {
            let pooled = db.reader().unwrap();
            let oracle = db.open_reader_unpooled().unwrap();
            let p: (i64, String) = pooled
                .query_row("SELECT k, label FROM t2", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap();
            let o: (i64, String) = oracle
                .query_row("SELECT k, label FROM t2", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap();
            assert_eq!(p, o);
            assert_eq!(p, (42, "created".to_owned()));
        }

        db.writer().execute_batch("DROP TABLE t2").unwrap();
        {
            let pooled = db.reader().unwrap();
            let oracle = db.open_reader_unpooled().unwrap();
            let p_code = sqlite_err_code(
                pooled.query_row("SELECT k FROM t2", [], |row| row.get::<_, i64>(0)),
            );
            let o_code = sqlite_err_code(
                oracle.query_row("SELECT k FROM t2", [], |row| row.get::<_, i64>(0)),
            );
            assert_eq!(p_code, o_code);
            assert!(p_code.is_some(), "querying dropped table must fail");
        }
    }

    #[test]
    fn reader_pool_respects_max_idle_cap_and_non_blocking_overflow() {
        let (_dir, _path, db) = open_temp_db();
        db.write(|c| {
            c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);")
        })
        .unwrap();

        const CONCURRENT: usize = 16;
        const { assert!(CONCURRENT > MAX_IDLE_READERS) };

        // Two barriers ensure all 16 readers are held simultaneously (non-blocking overflow).
        let start_barrier = Barrier::new(CONCURRENT);
        let hold_barrier = Barrier::new(CONCURRENT);
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..CONCURRENT)
                .map(|_| {
                    s.spawn(|| {
                        start_barrier.wait();
                        let r = db.reader().unwrap();
                        let n: i64 = r
                            .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                            .unwrap();
                        assert_eq!(n, 1);
                        hold_barrier.wait();
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
        });

        assert_eq!(
            db.idle_reader_count(),
            MAX_IDLE_READERS,
            "idle pool must cap retained connections at MAX_IDLE_READERS"
        );

        // Repeated LIFO reuse keeps the idle count bounded without growing past MAX_IDLE_READERS.
        for _ in 0..20 {
            let r = db.reader().unwrap();
            assert_eq!(db.idle_reader_count(), MAX_IDLE_READERS - 1);
            let n: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            assert_eq!(n, 1);
            drop(r);
            assert_eq!(db.idle_reader_count(), MAX_IDLE_READERS);
        }

        // Checking out more than MAX_IDLE_READERS sequentially drains pool then overflows cleanly.
        {
            let readers: Vec<_> = (0..MAX_IDLE_READERS + 4)
                .map(|_| db.reader().unwrap())
                .collect();
            assert_eq!(db.idle_reader_count(), 0);
            for r in &readers {
                let n: i64 = r
                    .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                    .unwrap();
                assert_eq!(n, 1);
            }
        }
        assert_eq!(db.idle_reader_count(), MAX_IDLE_READERS);
    }

    #[test]
    fn reader_pool_discards_dirty_and_panicking_connections() {
        let (_dir, _path, db) = open_temp_db();
        db.write(|c| {
            c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);")
        })
        .unwrap();
        assert_eq!(db.idle_reader_count(), 0);

        // Leaked BEGIN + SELECT -> discarded on drop.
        {
            let r = db.reader().unwrap();
            r.execute_batch("BEGIN").unwrap();
            let _: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            assert!(!r.is_autocommit());
        }
        assert_eq!(
            db.idle_reader_count(),
            0,
            "leaked BEGIN + SELECT must not be returned to the idle pool"
        );

        // Bare leaked BEGIN -> discarded on drop.
        {
            let r = db.reader().unwrap();
            r.execute_batch("BEGIN").unwrap();
            assert!(!r.is_autocommit());
        }
        assert_eq!(
            db.idle_reader_count(),
            0,
            "bare leaked BEGIN must not be returned to the idle pool"
        );

        // Caught panic while holding a clean reader -> discarded on unwind.
        let panicked_clean = catch_unwind(AssertUnwindSafe(|| {
            let r = db.reader().unwrap();
            let _: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            assert!(r.is_autocommit());
            panic!("boom clean");
        }));
        assert!(panicked_clean.is_err());
        assert_eq!(
            db.idle_reader_count(),
            0,
            "reader dropped during panic unwind must not be returned to the idle pool"
        );

        // Caught panic while holding a dirty reader -> discarded on unwind.
        let panicked_dirty = catch_unwind(AssertUnwindSafe(|| {
            let r = db.reader().unwrap();
            r.execute_batch("BEGIN").unwrap();
            let _: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            panic!("boom dirty");
        }));
        assert!(panicked_dirty.is_err());
        assert_eq!(db.idle_reader_count(), 0);

        // Contrast: a clean checkout + drop IS returned to the pool.
        {
            let r = db.reader().unwrap();
            let _: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
        }
        assert_eq!(
            db.idle_reader_count(),
            1,
            "clean reader must be returned to the idle pool"
        );
    }

    #[test]
    fn reader_pool_drop_never_panics_when_mutex_poisoned() {
        let (dir, db_path, db) = open_temp_db();
        let wal_path = sidecar_path(&db_path, "-wal");
        let shm_path = sidecar_path(&db_path, "-shm");
        db.write(|c| {
            c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);")
        })
        .unwrap();

        // Populate pool with 1 idle reader, then poison `db.readers`.
        {
            let _r = db.reader().unwrap();
        }
        assert_eq!(db.idle_reader_count(), 1);

        let poisoned = catch_unwind(AssertUnwindSafe(|| {
            let _guard = db.readers.lock().unwrap();
            panic!("poison readers mutex");
        }));
        assert!(poisoned.is_err());
        assert!(db.readers.is_poisoned());

        // Checkout and Drop of `PooledReader` must not panic when pool mutex is poisoned.
        {
            let r = db.reader().unwrap();
            let n: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            assert_eq!(n, 1);
        }

        // Unwinding Drop with a poisoned pool mutex must also not double-panic.
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let r = db.reader().unwrap();
            let _: i64 = r
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
            panic!("unwind with poisoned mutex");
        }));
        assert!(panicked.is_err());

        // Dropping `Db` itself with a poisoned `readers` mutex must clean up WAL/SHM cleanly.
        drop(db);
        assert!(!wal_path.exists());
        assert!(!shm_path.exists());
        dir.close()
            .expect("temp dir should delete cleanly after dropping poisoned Db");
    }
}
