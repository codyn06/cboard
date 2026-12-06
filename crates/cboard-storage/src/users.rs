//! Users (migration 022 `cboard_set_display_name`). Locally there is one user, created on first run.

use crate::{Db, DbError};
use cboard_core::{
    error::DbCode,
    text::{js_trim, utf16_len},
    time::Timestamp,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

/// Inserts a user. `email` stays NULL for the local user; the table CHECK guards its format.
pub fn create(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    email: Option<&str>,
    display_name: Option<&str>,
) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO users(id, email, display_name, created_at) VALUES (?1, ?2, ?3, ?4)",
        (id, email, display_name, now.to_string()),
    )?;
    Ok(())
}

/// `{id, email, display_name}` of a user, or None.
pub fn get(conn: &Connection, id: &str) -> Result<Option<Value>, DbError> {
    Ok(conn
        .query_row(
            "SELECT email, display_name FROM users WHERE id=?1",
            [id],
            |r| {
                Ok(json!({
                    "id": id,
                    "email": r.get::<_, Option<String>>(0)?,
                    "display_name": r.get::<_, Option<String>>(1)?,
                }))
            },
        )
        .optional()?)
}

/// A person changes their own display name: trimmed, 1 to 200 characters. Returns the stored name.
pub fn set_display_name(db: &Db, actor: &str, name: &str) -> Result<String, DbError> {
    let name = js_trim(name);
    if !(1..=200).contains(&utf16_len(name)) {
        return Err(DbError::coded(
            DbCode::BadInput,
            "display name must be 1 to 200 characters",
        ));
    }
    db.write(|conn| {
        let changed = conn.execute(
            "UPDATE users SET display_name=?2 WHERE id=?1",
            (actor.to_ascii_lowercase(), name),
        )?;
        if changed == 0 {
            return Err(DbError::coded(DbCode::Forbidden, "unknown user"));
        }
        Ok(name.to_owned())
    })
}
