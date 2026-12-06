//! Connection policy (spec section 3): one writer connection behind a mutex, WAL, foreign keys
//! on, `busy_timeout=5000`; readers are separate `query_only` connections.

use cboard_core::{
    error::DbCode,
    text::{norm_title, similarity},
};
use rusqlite::{functions::FunctionFlags, Connection, OpenFlags};
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

/// SQLite must be at least this version (FTS5 `contentless_delete`, `json_group_array ORDER BY`).
pub const MIN_SQLITE_VERSION: i32 = 3_044_000;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// A trigger or CHECK raised a message with a `CBnnn:` prefix.
    #[error("{}: {message}", code.as_str())]
    Coded { code: DbCode, message: String },
    #[error("sqlite: {0}")]
    Sqlite(rusqlite::Error),
    #[error("{0}")]
    Setup(String),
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
    writer: Mutex<Connection>,
}

impl Db {
    /// Opens (creating if absent) the database file. The caller makes sure the directory exists.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, DbError> {
        let path = path.into();
        let conn = Connection::open(&path)?;
        Self::setup(&conn, true)?;
        Ok(Self {
            path: Some(path),
            writer: Mutex::new(conn),
        })
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::setup(&conn, false)?;
        Ok(Self {
            path: None,
            writer: Mutex::new(conn),
        })
    }

    fn setup(conn: &Connection, wal: bool) -> Result<(), DbError> {
        if rusqlite::version_number() < MIN_SQLITE_VERSION {
            return Err(DbError::Setup(format!(
                "SQLite {} is too old, need >= 3.44",
                rusqlite::version()
            )));
        }
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        if wal {
            conn.pragma_update(None, "journal_mode", "WAL")?;
        }
        let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
        conn.create_scalar_function("similarity", 2, flags, |ctx| {
            let (a, b) = (ctx.get_raw(0), ctx.get_raw(1));
            Ok(match (a.as_str_or_null()?, b.as_str_or_null()?) {
                (Some(a), Some(b)) => Some(similarity(a, b)),
                _ => None,
            })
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
        Ok(())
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

    /// A fresh read-only connection. shortcut: opened per call, no pool; add one when reads get hot.
    pub fn reader(&self) -> Result<Connection, DbError> {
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
}
