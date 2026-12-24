//! Deterministic context packing for `graph_pack` (D-13: no inference). Pure: callers read the graph.

use super::dead_end::DeadEnd;
use serde::Serialize;
use std::collections::HashSet;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dead_end: Option<DeadEnd>,
    pub body: String,
    /// Closed, superseded, expired or a dead end (ranking only).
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

/// Bytes kept free for the `sync_status` a server adds to the result.
const RESERVE: usize = 40;
/// A long body is first cut to this share of the budget, so that neighbours still fit.
const BODY_SHARE: usize = 4;

fn size(pack: &Pack) -> usize {
    serde_json::to_vec(pack).map_or(usize::MAX, |v| v.len())
}

/// Cuts `s` to at most `max` bytes on a character boundary; true when it was shortened.
fn cut(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    true
}

fn drop_dangling(pack: &mut Pack) {
    let ids: HashSet<&str> = pack.nodes.iter().map(|n| n.id.as_str()).collect();
    pack.edges
        .retain(|e| ids.contains(e.from.as_str()) && ids.contains(e.to.as_str()));
}

/// INV: the serialized `Pack` is at most `4 * token_budget` bytes; nodes are ordered target first,
/// then current before demoted, nearer first, then by id; every edge joins two returned nodes.
pub fn pack(
    target: String,
    token_budget: usize,
    mut nodes: Vec<PackNode>,
    edges: Vec<PackEdge>,
) -> Pack {
    nodes.sort_by(|a, b| {
        (a.distance > 0, a.demoted, a.distance, &a.id).cmp(&(
            b.distance > 0,
            b.demoted,
            b.distance,
            &b.id,
        ))
    });
    let mut out = Pack {
        target,
        nodes,
        edges,
        truncated: false,
    };
    drop_dangling(&mut out);
    let max = token_budget.saturating_mul(4).saturating_sub(RESERVE);
    if size(&out) <= max {
        return out;
    }
    out.truncated = true;
    for node in &mut out.nodes {
        cut(&mut node.body, max / BODY_SHARE);
    }
    while out.nodes.len() > 1 && size(&out) > max {
        out.nodes.pop();
        drop_dangling(&mut out);
    }
    // Only the first node is left: shorten its body, then give up edges, its dead-end paths, the
    // node and the target.
    while size(&out) > max {
        if let Some(n) = out.nodes.first_mut().filter(|n| !n.body.is_empty()) {
            let half = n.body.len() / 2;
            cut(&mut n.body, half);
        } else if !out.edges.is_empty() {
            out.edges.pop();
        } else if let Some(n) = out.nodes.first_mut().filter(|n| n.dead_end.is_some()) {
            n.dead_end = n.dead_end.take().and_then(|mut d| {
                d.paths.pop();
                (!d.paths.is_empty()).then_some(d)
            });
        } else if out.nodes.pop().is_none() {
            let half = out.target.len() / 2;
            if !cut(&mut out.target, half) {
                break;
            }
        }
    }
    out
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
            dead_end: None,
            body: String::new(),
            demoted: false,
            distance,
        };
        let out = pack("t".into(), 1500, vec![node("a", 1), node("z", 0)], vec![]);
        let ids: Vec<&str> = out.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["z", "a"]);
    }

    fn node(id: &str, distance: u8, demoted: bool, body: &str) -> PackNode {
        PackNode {
            id: id.into(),
            node_type: "task".into(),
            title: id.into(),
            status: None,
            path: None,
            dead_end: None,
            body: body.into(),
            demoted,
            distance,
        }
    }

    fn edge(from: &str, to: &str) -> PackEdge {
        PackEdge {
            from: from.into(),
            to: to.into(),
            edge_type: "mentions".into(),
        }
    }

    #[test]
    fn orders_current_before_demoted_then_nearer_then_id() {
        let nodes = vec![
            node("a", 1, true, ""),
            node("d", 2, false, ""),
            node("c", 1, false, ""),
            node("b", 1, false, ""),
            node("z", 0, true, ""),
        ];
        let out = pack("t".into(), 1500, nodes, vec![edge("z", "gone")]);
        let ids: Vec<&str> = out.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["z", "b", "c", "d", "a"]);
        assert!(out.edges.is_empty());
        assert!(!out.truncated);
    }

    #[test]
    fn stays_within_the_budget_and_cuts_on_char_boundaries() {
        let body = "\u{e9}\"\n".repeat(2000);
        let nodes: Vec<PackNode> = (0..20)
            .map(|i| node(&format!("n{i:02}"), u8::from(i > 0), false, &body))
            .collect();
        let edges: Vec<PackEdge> = (1..20).map(|i| edge("n00", &format!("n{i:02}"))).collect();
        for budget in [MIN_TOKEN_BUDGET, 201, 999, DEFAULT_TOKEN_BUDGET] {
            let out = pack("t".into(), budget, nodes.clone(), edges.clone());
            assert!(size(&out) <= 4 * budget - RESERVE, "{budget}");
            assert!(out.truncated);
            assert_eq!(out.nodes[0].id, "n00");
            let kept: HashSet<&str> = out.nodes.iter().map(|n| n.id.as_str()).collect();
            assert!(out.edges.iter().all(|e| kept.contains(e.to.as_str())));
        }
    }

    #[test]
    fn a_huge_dead_end_tag_is_cut_before_its_node_is_dropped() {
        let mut big = node("a", 0, true, "x");
        big.dead_end = Some(DeadEnd {
            paths: (0..20)
                .map(|i| format!("{i:02}{}", "p".repeat(300)))
                .collect(),
            reason: None,
        });
        let out = pack("t".into(), MIN_TOKEN_BUDGET, vec![big], vec![]);
        assert!(size(&out) <= 4 * MIN_TOKEN_BUDGET - RESERVE);
        assert!(out.truncated);
        assert_eq!(out.nodes.len(), 1);
        assert!(out.nodes[0].dead_end.as_ref().unwrap().paths[0].starts_with("00"));
    }

    #[test]
    fn a_huge_target_text_and_title_still_fit() {
        let mut big = node("a", 0, false, "x");
        big.title = "t".repeat(5000);
        let out = pack("q".repeat(5000), MIN_TOKEN_BUDGET, vec![big], vec![]);
        assert!(size(&out) <= 4 * MIN_TOKEN_BUDGET);
        assert!(out.truncated);
    }
}
