//! Deterministic context packing for `graph_pack` (D-13: no inference). Pure: callers read the graph.

use serde::Serialize;

pub const DEFAULT_TOKEN_BUDGET: usize = 1500;
pub const MIN_TOKEN_BUDGET: usize = 200;
pub const MAX_TOKEN_BUDGET: usize = 20_000;
pub const MAX_HOPS: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub body: String,
    /// Closed, superseded or expired (ranking only).
    #[serde(skip)]
    pub demoted: bool,
    /// Hops from the target; 0 is the target itself (ranking only).
    #[serde(skip)]
    pub distance: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackEdge {
    pub from: String,
    pub to: String,
    #[serde(rename = "type")]
    pub edge_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pack {
    pub target: String,
    pub nodes: Vec<PackNode>,
    pub edges: Vec<PackEdge>,
    pub truncated: bool,
}

/// INV: the serialized `Pack` is at most `4 * token_budget` bytes; nodes are ordered target first,
/// then current before demoted, nearer first, then by id; every edge joins two returned nodes.
pub fn pack(
    target: String,
    _token_budget: usize,
    _nodes: Vec<PackNode>,
    _edges: Vec<PackEdge>,
) -> Pack {
    Pack {
        target,
        nodes: Vec::new(),
        edges: Vec::new(),
        truncated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_the_target_first() {
        let node = |id: &str, distance| PackNode {
            id: id.into(),
            node_type: "task".into(),
            title: id.into(),
            status: None,
            path: None,
            body: String::new(),
            demoted: false,
            distance,
        };
        let out = pack("t".into(), 1500, vec![node("a", 1), node("z", 0)], vec![]);
        let ids: Vec<&str> = out.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["z", "a"]);
    }
}
