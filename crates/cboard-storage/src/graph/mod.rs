//! Graph storage: contributions (the only writer), ranked reads, documents, health, publish marks.
//! Authorization is the caller's: functions take the already-decided inputs (actor id, scopes,
//! `read_context`, `can_publish`), exactly the values the Node access service produced.

/// Shares a long list of comparisons out to the named tests, which then run side by side. Each test
/// calls `$compare` with `(group, groups)` and takes every `groups`-th entry, from `group` on. One
/// list of names makes both the tests and the groups, so none can be left out.
#[cfg(test)]
macro_rules! shared_out {
    ($compare:expr; $($test:ident)*) => {
        const TESTS: &[&str] = &[$(stringify!($test)),*];

        $(
            #[test]
            fn $test() {
                let group = TESTS.iter().position(|t| *t == stringify!($test)).unwrap();
                $compare((group, TESTS.len()));
            }
        )*
    };
}

pub mod changes;
pub mod clean;
pub mod contributions;
pub mod documents;
pub mod health;
pub mod links;
pub mod pack;
pub mod read;
pub mod search;
#[cfg(test)]
pub(crate) mod test_seed;
pub mod visibility;

use crate::DbError;
use rusqlite::{types::Value as Sql, Connection, ToSql};
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    /// A rule of the graph API: HTTP status, stable code, message (the Node `GraphError`).
    #[error("{code}: {message}")]
    Api {
        status: u16,
        code: &'static str,
        message: String,
    },
    /// Typed database error (`CBnnn:` trigger message, e.g. CB451 archived) or a SQLite failure.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl GraphError {
    pub fn api(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self::Api {
            status,
            code,
            message: message.into(),
        }
    }
}

impl From<rusqlite::Error> for GraphError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(DbError::from(e))
    }
}

pub type GResult<T> = Result<T, GraphError>;

/// Named SQL parameters. Only names that occur in a statement are bound (rusqlite rejects extras).
pub(crate) type Params = Vec<(&'static str, Sql)>;

fn uses(sql: &str, name: &str) -> bool {
    let mut from = 0;
    while let Some(p) = sql[from..].find(name) {
        let end = from + p + name.len();
        match sql[end..].chars().next() {
            Some(c) if c.is_alphanumeric() || c == '_' => from = end,
            _ => return true,
        }
    }
    false
}

pub(crate) fn query_all<T>(
    conn: &Connection,
    sql: &str,
    params: &Params,
    mut f: impl FnMut(&rusqlite::Row<'_>) -> GResult<T>,
) -> GResult<Vec<T>> {
    let bound: Vec<(&str, &dyn ToSql)> = params
        .iter()
        .filter(|(n, _)| uses(sql, n))
        .map(|(n, v)| (*n, v as &dyn ToSql))
        .collect();
    let mut st = conn.prepare(sql)?;
    let mut rows = st.query(&bound[..])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(f(r)?);
    }
    Ok(out)
}

pub(crate) fn text(s: &str) -> Sql {
    Sql::Text(s.to_owned())
}
pub(crate) fn opt_text(s: Option<&str>) -> Sql {
    s.map_or(Sql::Null, text)
}
pub(crate) fn int(i: i64) -> Sql {
    Sql::Integer(i)
}
pub(crate) fn opt_int(i: Option<i64>) -> Sql {
    i.map_or(Sql::Null, Sql::Integer)
}
pub(crate) fn flag(b: bool) -> Sql {
    Sql::Integer(i64::from(b))
}
/// A string list as a JSON array parameter for `json_each`; NULL when absent.
pub(crate) fn list(v: Option<&[String]>) -> Sql {
    v.map_or(Sql::Null, |v| {
        Sql::Text(Value::from(v.to_vec()).to_string())
    })
}

/// Byte length of the compact JSON (what the Node budgets measure).
pub(crate) fn bytes(v: &Value) -> usize {
    v.to_string().len()
}

pub(crate) fn is_uuid(s: &str) -> bool {
    cboard_core::graph::documents::is_uuid_shape(s)
}

/// `id()` of read.ts: 400 invalid_id unless a UUID; storage ids are lowercase.
pub(crate) fn check_id(s: &str) -> GResult<String> {
    if is_uuid(s) {
        Ok(s.to_ascii_lowercase())
    } else {
        Err(GraphError::api(400, "invalid_id", "Expected UUID"))
    }
}

pub(crate) fn bound(value: i64, min: i64, max: i64) -> GResult<i64> {
    if value < min || value > max {
        Err(GraphError::api(
            400,
            "invalid_bound",
            format!("Expected integer {min}..{max}"),
        ))
    } else {
        Ok(value)
    }
}

/// Runs `f` in one read transaction (a stable snapshot) unless the connection already is in one.
pub(crate) fn in_read_tx<T>(conn: &Connection, f: impl FnOnce() -> GResult<T>) -> GResult<T> {
    if !conn.is_autocommit() {
        return f();
    }
    conn.execute_batch("BEGIN")?;
    let r = f();
    let _ = conn.execute_batch(if r.is_ok() { "COMMIT" } else { "ROLLBACK" });
    r
}

pub(crate) fn json_col(row: &rusqlite::Row<'_>, name: &str) -> GResult<Value> {
    let s: String = row.get(name)?;
    serde_json::from_str(&s).map_err(|e| GraphError::api(500, "INVALID_STATE", e.to_string()))
}

/// `nodeFrom` of rows.ts: a node row of the visibility CTE as the API object.
pub(crate) fn node_json(row: &rusqlite::Row<'_>) -> GResult<Value> {
    let ty: String = row.get("type")?;
    let mut m = serde_json::Map::new();
    let s = |n: &str| -> GResult<Value> { Ok(Value::String(row.get::<_, String>(n)?)) };
    m.insert("id".into(), s("id")?);
    m.insert("projectId".into(), s("project_id")?);
    m.insert("revision".into(), row.get::<_, i64>("revision")?.into());
    m.insert(
        "layer".into(),
        cboard_core::graph::registry::layer_of(&ty)
            .unwrap_or("")
            .into(),
    );
    m.insert("type".into(), ty.into());
    m.insert("title".into(), s("title")?);
    m.insert("body".into(), s("body")?);
    if let Some(st) = row.get::<_, Option<String>>("status")? {
        m.insert("status".into(), st.into());
    }
    m.insert("aliases".into(), json_col(row, "aliases")?);
    m.insert("properties".into(), json_col(row, "properties")?);
    m.insert("provenance".into(), json_col(row, "provenance")?);
    m.insert("derivation".into(), s("derivation")?);
    m.insert("lifecycle".into(), s("lifecycle")?);
    m.insert("namespace".into(), s("namespace")?);
    if let Some(k) = row.get::<_, Option<String>>("client_key")? {
        m.insert("clientKey".into(), k.into());
    }
    m.insert("createdBy".into(), s("created_by")?);
    m.insert("contributionId".into(), s("contribution_id")?);
    m.insert("createdAt".into(), s("created_at")?);
    m.insert(
        "graphRevision".into(),
        row.get::<_, i64>("graph_revision")?.into(),
    );
    m.insert(
        "public".into(),
        (row.get::<_, i64>("is_public")? != 0).into(),
    );
    if let Some(r) = row
        .get::<_, Option<String>>("reason")?
        .filter(|r| !r.is_empty())
    {
        m.insert("reason".into(), r.into());
    }
    if let Some(r) = row
        .get::<_, Option<String>>("merged_into")?
        .filter(|r| !r.is_empty())
    {
        m.insert("mergedInto".into(), r.into());
    }
    Ok(Value::Object(m))
}

/// `edgeFrom` of rows.ts.
pub(crate) fn edge_json(row: &rusqlite::Row<'_>) -> GResult<Value> {
    let mut m = serde_json::Map::new();
    let s = |n: &str| -> GResult<Value> { Ok(Value::String(row.get::<_, String>(n)?)) };
    m.insert("id".into(), s("id")?);
    m.insert("projectId".into(), s("project_id")?);
    m.insert("revision".into(), row.get::<_, i64>("revision")?.into());
    m.insert("type".into(), s("type")?);
    m.insert("from".into(), s("from_id")?);
    m.insert("to".into(), s("to_id")?);
    m.insert("properties".into(), json_col(row, "properties")?);
    m.insert("provenance".into(), json_col(row, "provenance")?);
    m.insert("derivation".into(), s("derivation")?);
    m.insert("lifecycle".into(), s("lifecycle")?);
    m.insert("createdBy".into(), s("created_by")?);
    m.insert("contributionId".into(), s("contribution_id")?);
    m.insert(
        "graphRevision".into(),
        row.get::<_, i64>("graph_revision")?.into(),
    );
    m.insert("createdAt".into(), s("created_at")?);
    if let Some(r) = row
        .get::<_, Option<String>>("reason")?
        .filter(|r| !r.is_empty())
    {
        m.insert("reason".into(), r.into());
    }
    Ok(Value::Object(m))
}
