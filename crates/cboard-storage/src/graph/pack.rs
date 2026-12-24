//! Reads behind `graph_pack` and `impacted_tests`.

use super::read::Reader;
use super::GResult;
use serde_json::{json, Value};

impl Reader<'_> {
    /// INV: `target` is a node id, a repo path, `path#symbol`, else search text; the result is
    /// `{target, nodes, edges, truncated}` under `token_budget` (4 bytes per token), <= 2 hops.
    pub fn graph_pack(&self, target: &str, _token_budget: usize) -> GResult<Value> {
        Ok(json!({"target": target, "nodes": [], "edges": [], "truncated": false}))
    }

    /// INV: `symbols` are `path#symbol` or bare names; the result is
    /// `{tests: [{path, reason}], unmapped, truncated}`.
    pub fn impacted_tests(&self, _paths: &[String], _symbols: &[String]) -> GResult<Value> {
        Ok(json!({"tests": [], "unmapped": [], "truncated": false}))
    }
}
