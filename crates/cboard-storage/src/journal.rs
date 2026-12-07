//! Project journals (migration 020, packages/api/src/journal.ts): a "human" and an "ai" journal per
//! project. People write the human journal, agents the AI one; only an entry's author edits,
//! archives ("deletes") or ticks it done. Access is decided by the journal.read / journal.write
//! policy actions; outsiders get 404.

use crate::{
    access::{authorize, AccessError, Principal},
    Db,
};
use cboard_core::{
    graph::documents::is_uuid_shape,
    policy::{Action, Surface},
    seams::IdGen,
    text::{js_trim, utf16_len},
    time::Timestamp,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

pub const TITLE_MAX: usize = 200;
pub const BODY_MAX: usize = 20_000;
pub const TAGS_MAX: usize = 10;
pub const TAG_MAX: usize = 40;
pub const DEFAULT_PAGE: f64 = 50.0;
pub const MAX_PAGE: f64 = 200.0;

const KINDS: [&str; 4] = ["did", "plan", "idea", "note"];
const COLUMNS: &str =
    "id, project_id, journal, author_id, author_kind, kind, title, body_md, tags, done_at, created_at, updated_at";

/// List filters exactly as the HTTP layer parses them: strings from the query, `limit` as a number
/// (`Number(raw)`, so possibly NaN).
#[derive(Debug, Default, Clone)]
pub struct Query {
    pub journal: Option<String>,
    pub kind: Option<String>,
    pub since: Option<String>,
    pub limit: Option<f64>,
    pub cursor: Option<String>,
}

fn bad(code: &'static str) -> AccessError {
    AccessError::new(400, code)
}

/// A string value of 1.. `max` UTF-16 units (after the optional trim), no NUL.
fn text(
    value: &Value,
    code: &'static str,
    min: usize,
    max: usize,
    trim: bool,
) -> Result<String, AccessError> {
    let s = value.as_str().ok_or_else(|| bad(code))?;
    let s = if trim { js_trim(s) } else { s };
    if !(min..=max).contains(&utf16_len(s)) || s.contains('\0') {
        return Err(bad(code));
    }
    Ok(s.to_owned())
}

fn tag_list(value: &Value) -> Result<Vec<String>, AccessError> {
    let items = value
        .as_array()
        .filter(|a| a.len() <= TAGS_MAX)
        .ok_or_else(|| bad("INVALID_TAGS"))?;
    items
        .iter()
        .map(|t| text(t, "INVALID_TAGS", 1, TAG_MAX, true))
        .collect()
}

fn one_of(value: &str, allowed: &[&str], code: &'static str) -> Result<String, AccessError> {
    if allowed.contains(&value) {
        Ok(value.to_owned())
    } else {
        Err(bad(code))
    }
}

/// Who the caller writes as: people write the human journal, agents the AI one.
fn who(principal: &Principal) -> Result<(Surface, &'static str, String), AccessError> {
    match principal {
        Principal::Human { id } => Ok((Surface::Human, "human", id.to_ascii_lowercase())),
        Principal::Agent(a) => Ok((Surface::Ai, "agent", a.id.to_ascii_lowercase())),
        Principal::LocalAgent { id, .. } => Ok((Surface::Ai, "agent", id.to_ascii_lowercase())),
        Principal::Anonymous => Err(AccessError::new(404, "not_found")),
    }
}

fn entry_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let tags: String = r.get("tags")?;
    Ok(json!({
        "id": r.get::<_, String>("id")?,
        "project_id": r.get::<_, String>("project_id")?,
        "journal": r.get::<_, String>("journal")?,
        "author_id": r.get::<_, String>("author_id")?,
        "author_kind": r.get::<_, String>("author_kind")?,
        "kind": r.get::<_, String>("kind")?,
        "title": r.get::<_, String>("title")?,
        "body_md": r.get::<_, String>("body_md")?,
        "tags": serde_json::from_str::<Value>(&tags).unwrap_or(Value::Null),
        "done_at": r.get::<_, Option<String>>("done_at")?,
        "created_at": r.get::<_, String>("created_at")?,
        "updated_at": r.get::<_, String>("updated_at")?,
    }))
}

fn fetch(conn: &Connection, id: &str) -> Result<Value, AccessError> {
    Ok(conn.query_row(
        &format!("SELECT {COLUMNS} FROM journal_entries WHERE id=?1"),
        [id],
        entry_json,
    )?)
}

/// Newest first, archived entries hidden, keyset paging on (created_at, id). Returns
/// `{entries, next_cursor}`.
pub fn list(
    conn: &Connection,
    now: Timestamp,
    principal: &Principal,
    project_id: &str,
    q: &Query,
) -> Result<Value, AccessError> {
    let project = authorize(conn, now, principal, project_id, Action::JournalRead, None)?.id;
    let mut sql = format!(
        "SELECT {COLUMNS} FROM journal_entries WHERE project_id=?1 AND archived_at IS NULL"
    );
    let mut params: Vec<rusqlite::types::Value> = vec![project.clone().into()];
    let mut add = |clause: &str, v: rusqlite::types::Value| {
        params.push(v);
        sql.push_str(&format!(
            " AND {}",
            clause.replace('@', &format!("?{}", params.len()))
        ));
    };
    if let Some(j) = &q.journal {
        add(
            "journal = @",
            one_of(j, &["human", "ai"], "INVALID_JOURNAL")?.into(),
        );
    }
    if let Some(k) = &q.kind {
        add("kind = @", one_of(k, &KINDS, "INVALID_KIND")?.into());
    }
    if let Some(s) = &q.since {
        let at = Timestamp::parse_lenient(s).ok_or_else(|| bad("INVALID_SINCE"))?;
        add("created_at >= @", at.to_string().into());
    }
    if let Some(c) = &q.cursor {
        let c = c.to_ascii_lowercase();
        let found = is_uuid_shape(&c)
            && conn
                .query_row(
                    "SELECT 1 FROM journal_entries WHERE id=?1 AND project_id=?2",
                    (&c, &project),
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
        if !found {
            return Err(bad("INVALID_CURSOR"));
        }
        add(
            "(created_at, id) < (SELECT created_at, id FROM journal_entries WHERE id = @ AND project_id = ?1)",
            c.into(),
        );
    }
    let limit = q.limit.unwrap_or(DEFAULT_PAGE);
    if limit.fract() != 0.0 || !(1.0..=MAX_PAGE).contains(&limit) {
        return Err(bad("INVALID_LIMIT"));
    }
    let limit = limit as usize;
    params.push(((limit + 1) as i64).into());
    sql.push_str(&format!(
        " ORDER BY created_at DESC, id DESC LIMIT ?{}",
        params.len()
    ));
    let mut st = conn.prepare(&sql)?;
    let mut rows = st
        .query_map(rusqlite::params_from_iter(params.iter()), entry_json)?
        .collect::<Result<Vec<_>, _>>()?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = if more {
        rows.last().map(|r| r["id"].clone())
    } else {
        None
    };
    Ok(json!({"entries": rows, "next_cursor": next.unwrap_or(Value::Null)}))
}

/// New entry from `{kind, title, body_md?, tags?}`.
pub fn create(
    db: &Db,
    ids: &dyn IdGen,
    now: Timestamp,
    principal: &Principal,
    project_id: &str,
    input: &Value,
) -> Result<Value, AccessError> {
    db.write(|conn| {
        let (side, author_kind, author_id) = who(principal)?;
        let project = authorize(conn, now, principal, project_id, Action::JournalWrite, Some(side))?.id;
        let kind = input
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("INVALID_KIND"))
            .and_then(|k| one_of(k, &KINDS, "INVALID_KIND"))?;
        let title = text(input.get("title").unwrap_or(&Value::Null), "INVALID_TITLE", 1, TITLE_MAX, true)?;
        let body = match input.get("body_md") {
            None => String::new(),
            Some(b) => text(b, "INVALID_BODY_MD", 0, BODY_MAX, false)?,
        };
        let tags = match input.get("tags") {
            None => Vec::new(),
            Some(t) => tag_list(t)?,
        };
        let id = ids.new_id().to_string();
        conn.execute(
            "INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title, body_md, tags, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)",
            (
                &id,
                &project,
                side.as_str(),
                author_kind,
                &author_id,
                &kind,
                &title,
                &body,
                json!(tags).to_string(),
                now.to_string(),
            ),
        )?;
        fetch(conn, &id)
    })
}

/// The caller's own live entry. Outsiders: not_found; other people's entries: forbidden.
fn own(
    conn: &Connection,
    now: Timestamp,
    principal: &Principal,
    project_id: &str,
    entry_id: &str,
) -> Result<Value, AccessError> {
    let project = authorize(conn, now, principal, project_id, Action::JournalRead, None)?.id;
    let entry_id = entry_id.to_ascii_lowercase();
    let row = if is_uuid_shape(&entry_id) {
        conn.query_row(
            &format!("SELECT {COLUMNS} FROM journal_entries WHERE id=?1 AND project_id=?2 AND archived_at IS NULL"),
            (&entry_id, &project),
            entry_json,
        )
        .optional()?
    } else {
        None
    };
    let row = row.ok_or_else(|| AccessError::new(404, "not_found"))?;
    // Role, scope, side and archived project are decided by the policy for the entry's own side.
    let side = if row["journal"] == "ai" {
        Surface::Ai
    } else {
        Surface::Human
    };
    authorize(
        conn,
        now,
        principal,
        &project,
        Action::JournalWrite,
        Some(side),
    )?;
    let (_, author_kind, author_id) = who(principal)?;
    if row["author_kind"] != author_kind || row["author_id"] != author_id.as_str() {
        return Err(AccessError::new(403, "forbidden"));
    }
    Ok(row)
}

/// Patch from `{title?, body_md?, tags?, done?}`; `done` only for plans.
pub fn update(
    db: &Db,
    now: Timestamp,
    principal: &Principal,
    project_id: &str,
    entry_id: &str,
    patch: &Value,
) -> Result<Value, AccessError> {
    db.write(|conn| {
        let row = own(conn, now, principal, project_id, entry_id)?;
        let id = row["id"].as_str().unwrap_or_default().to_owned();
        let mut sets: Vec<(&str, rusqlite::types::Value)> = Vec::new();
        if let Some(t) = patch.get("title") {
            sets.push((
                "title",
                text(t, "INVALID_TITLE", 1, TITLE_MAX, true)?.into(),
            ));
        }
        if let Some(b) = patch.get("body_md") {
            sets.push((
                "body_md",
                text(b, "INVALID_BODY_MD", 0, BODY_MAX, false)?.into(),
            ));
        }
        if let Some(t) = patch.get("tags") {
            sets.push(("tags", json!(tag_list(t)?).to_string().into()));
        }
        if let Some(d) = patch.get("done") {
            let done = d.as_bool().ok_or_else(|| bad("INVALID_DONE"))?;
            if row["kind"] != "plan" {
                return Err(bad("DONE_ONLY_FOR_PLANS"));
            }
            sets.push(("done_at", done_value(&row, done, now)));
        }
        if sets.is_empty() {
            return Err(bad("NOTHING_TO_UPDATE"));
        }
        write_entry(conn, now, &id, sets)
    })
}

fn done_value(row: &Value, done: bool, now: Timestamp) -> rusqlite::types::Value {
    if !done {
        return rusqlite::types::Value::Null;
    }
    row["done_at"]
        .as_str()
        .map_or_else(|| now.to_string(), str::to_owned)
        .into()
}

fn write_entry(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    sets: Vec<(&str, rusqlite::types::Value)>,
) -> Result<Value, AccessError> {
    let mut sql = String::from("UPDATE journal_entries SET updated_at=?1");
    let mut params: Vec<rusqlite::types::Value> =
        vec![now.to_string().into(), id.to_owned().into()];
    for (column, value) in sets {
        params.push(value);
        sql.push_str(&format!(", {column}=?{}", params.len()));
    }
    sql.push_str(" WHERE id=?2");
    conn.execute(&sql, rusqlite::params_from_iter(params.iter()))?;
    fetch(conn, id)
}

/// Ticks a plan done or open; without `done` it flips the current state.
pub fn set_done(
    db: &Db,
    now: Timestamp,
    principal: &Principal,
    project_id: &str,
    entry_id: &str,
    done: Option<&Value>,
) -> Result<Value, AccessError> {
    let done = done
        .map(|d| d.as_bool().ok_or_else(|| bad("INVALID_DONE")))
        .transpose()?;
    db.write(|conn| {
        let row = own(conn, now, principal, project_id, entry_id)?;
        if row["kind"] != "plan" {
            return Err(bad("DONE_ONLY_FOR_PLANS"));
        }
        let next = done.unwrap_or(row["done_at"].is_null());
        let id = row["id"].as_str().unwrap_or_default().to_owned();
        write_entry(
            conn,
            now,
            &id,
            vec![("done_at", done_value(&row, next, now))],
        )
    })
}

/// Soft delete: the entry is archived (hidden from lists, frozen), never removed.
pub fn remove(
    db: &Db,
    now: Timestamp,
    principal: &Principal,
    project_id: &str,
    entry_id: &str,
) -> Result<(), AccessError> {
    db.write(|conn| {
        let row = own(conn, now, principal, project_id, entry_id)?;
        conn.execute(
            "UPDATE journal_entries SET archived_at=?2, updated_at=?2 WHERE id=?1",
            (row["id"].as_str().unwrap_or_default(), now.to_string()),
        )?;
        Ok(())
    })
}
