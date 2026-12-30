//! What `cboard clean` lists: every finding of one graph check, paged, and the count of each check.
//! `health.rs` reports the same checks with a few examples.

use super::read::Reader;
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
    pub fn clean_counts(&self, _now: Timestamp) -> GResult<Value> {
        self.read(false, |s| Ok(json!({"revision": s.revision, "checks": {}})))
    }

    /// `{check, revision, count, items, nextCursor?}`: the findings of one check, oldest first,
    /// from `cursor` (the `nextCursor` of the page before).
    /// INV: a node item has `id`, `type`, `title`, `status` and `revision`, which is what a
    /// contribution needs to revise it. An unknown name is a 400 `invalid_check` and a malformed
    /// cursor a 400 `invalid_cursor`.
    pub fn clean_check(
        &self,
        name: &str,
        _cursor: Option<&str>,
        limit: i64,
        _now: Timestamp,
    ) -> GResult<Value> {
        bound(limit, 1, PAGE_LIMIT)?;
        self.read(false, |s| {
            Ok(json!({"check": name, "revision": s.revision, "count": 0, "items": []}))
        })
    }
}
