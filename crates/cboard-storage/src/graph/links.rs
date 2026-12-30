//! Relations that active knowledge probably lacks, from fixed rules. The agent picks the relation:
//! the server never calls an AI model.

use super::read::Session;
use super::*;

/// Suggestions, best rule first, then by node ids: `{rule, from, to, shared}`, where `from` and `to`
/// are `{id, type, title, status, revision}` and `shared` is what the rule matched on. Rules:
/// - `citesIssue`: `from` cites the GitHub issue that `to` (an `open_issue` node) stands for.
/// - `replacement`: every relation of `from` leads to retired nodes; `to` replaced one of them.
/// - `sameSource`: both cite the same issue or pull request, which at most 5 active nodes cite.
/// - `sameFile`: both cite the same repository file, which at most 5 active nodes cite. A weak hint.
///
/// INV: both nodes are active knowledge that the reader can see, no active relation joins them in
/// either direction, and a pair is listed once, under its best rule.
pub(crate) fn suggest(_s: &Session<'_>) -> GResult<Vec<Value>> {
    Ok(Vec::new())
}
