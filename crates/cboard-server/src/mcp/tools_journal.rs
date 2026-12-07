//! Journal tools (ticket 4b): list_journal_entries, add_journal_entry, update_journal_entry. The
//! storage module checks the rules (an agent writes the AI journal only, only an entry's author
//! changes it); the arguments arrive schema-checked.

use super::tools_graph::{active_project, blocking, text, uuid, Args, Out};
use crate::app::AppState;
use cboard_storage::{
    access::Principal,
    journal::{self, Query},
};
use serde_json::{Map, Value};
use std::sync::Arc;

/// Entries per page when the caller names none (10 of 20,000 characters stay under 1 MiB).
const DEFAULT_LIMIT: f64 = 10.0;

pub async fn list_journal_entries(st: &Arc<AppState>, p: Principal, a: Args) -> Out {
    let id = active_project(st)?;
    let query = Query {
        journal: text(&a, "journal"),
        kind: text(&a, "kind"),
        since: text(&a, "since"),
        limit: Some(
            a.get("limit")
                .and_then(Value::as_f64)
                .unwrap_or(DEFAULT_LIMIT),
        ),
        cursor: uuid(&a, "cursor"),
    };
    blocking(st, move |st| {
        let conn = st.db.reader()?;
        Ok(journal::list(&conn, st.now(), &p, &id, &query)?)
    })
    .await
}

/// The arguments without the project id: the entry fields the storage module reads.
fn fields(a: &Args, skip: &[&str]) -> Value {
    let rest: Map<String, Value> = a
        .iter()
        .filter(|(k, _)| !skip.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Value::Object(rest)
}

pub async fn add_journal_entry(st: &Arc<AppState>, p: Principal, a: Args) -> Out {
    let (id, entry) = (active_project(st)?, fields(&a, &[]));
    let notify_pid = id.clone();
    let out = blocking(st, move |st| {
        Ok(journal::create(
            &st.db,
            &*st.ids,
            st.now(),
            &p,
            &id,
            &entry,
        )?)
    })
    .await?;
    st.sync.notify_local_change(&notify_pid);
    Ok(out)
}

pub async fn update_journal_entry(st: &Arc<AppState>, p: Principal, a: Args) -> Out {
    let id = active_project(st)?;
    let notify_pid = id.clone();
    let entry = text(&a, "entry_id").unwrap_or_default();
    let patch = fields(&a, &["entry_id"]);
    let out = blocking(st, move |st| {
        Ok(journal::update(&st.db, st.now(), &p, &id, &entry, &patch)?)
    })
    .await?;
    st.sync.notify_local_change(&notify_pid);
    Ok(out)
}
