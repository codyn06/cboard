//! What `cboard clean` lists: every finding of one graph check, paged, and the count of each check.
//! `health.rs` reports the same checks with a few examples.

use super::health::findings;
use super::read::{Reader, Session};
use super::*;
use cboard_core::time::Timestamp;
use serde_json::json;

/// The checks by name. A name is also the key of that check in `graph_health`, which leaves out
/// `missingLinks`.
pub const CHECKS: &[&str] = &[
    "orphans",
    "supersededActive",
    "closedNotes",
    "missingFiles",
    "finished",
    "missingLinks",
    "staleOpen",
    "activeHandoffs",
    "unknownStatus",
    "tooLarge",
    "tooThin",
    "nearDuplicates",
    "stalePages",
];

/// The most findings one page holds.
pub const PAGE_LIMIT: i64 = 200;

impl Reader<'_> {
    /// `{revision, checks: {<name>: <count>}}` over all of [`CHECKS`].
    /// INV: reads only; a count is the number of items that [`Reader::clean_check`] pages through.
    pub fn clean_counts(&self, now: Timestamp) -> GResult<Value> {
        self.read(false, |s| {
            let mut checks = json!({});
            for (name, found) in findings(s, now)? {
                checks[name] = found.len().into();
            }
            checks["missingLinks"] = super::links::suggest(s)?.len().into();
            Ok(json!({"revision": s.revision, "checks": checks}))
        })
    }

    /// `{check, revision, count, items, nextCursor?}`: the findings of one check, oldest first,
    /// from `cursor` (the `nextCursor` of the page before).
    /// INV: a node item has `id`, `type`, `title`, `status` and `revision`, which is what a
    /// contribution needs to revise it. An unknown name is a 400 `invalid_check` and a malformed
    /// cursor a 400 `invalid_cursor`.
    pub fn clean_check(
        &self,
        name: &str,
        cursor: Option<&str>,
        limit: i64,
        now: Timestamp,
    ) -> GResult<Value> {
        let limit = bound(limit, 1, PAGE_LIMIT)? as usize;
        if !CHECKS.contains(&name) {
            return Err(GraphError::api(
                400,
                "invalid_check",
                format!("Expected one of {}", CHECKS.join(", ")),
            ));
        }
        let offset = cursor.map_or(Ok(0), offset)?;
        self.read(false, |s| {
            let found = of_check(s, name, now)?;
            let items: Vec<&Value> = found.iter().skip(offset).take(limit).collect();
            let next = offset.saturating_add(items.len());
            let mut page = json!({"check": name, "revision": s.revision, "count": found.len(), "items": items});
            if next < found.len() {
                page["nextCursor"] = format!("{}:{next}", s.revision).into();
            }
            Ok(page)
        })
    }
}

/// The offset in `<revision>:<offset>`. A graph that moved on since is paged from the same offset.
fn offset(cursor: &str) -> GResult<usize> {
    cursor
        .split_once(':')
        .filter(|(revision, _)| revision.parse::<u64>().is_ok())
        .and_then(|(_, offset)| offset.parse().ok())
        .ok_or_else(|| GraphError::api(400, "invalid_cursor", "Malformed cursor"))
}

fn of_check(s: &Session<'_>, name: &str, now: Timestamp) -> GResult<Vec<Value>> {
    if name == "missingLinks" {
        return super::links::suggest(s);
    }
    Ok(findings(s, now)?
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, found)| found)
        .unwrap_or_default())
}
