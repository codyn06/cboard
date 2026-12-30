//! Result-size budgets of the graph tools (packages/mcp `fitBudget`, `fitList`, `cutText`): Claude Code
//! saves a tool result to a file instead of showing it above roughly 24 KB, so trailing items are
//! dropped (`truncated: true` plus a continuation cursor) and, as a last resort, a body is cut.

use super::WRAPPER_NOTICE;
use cboard_core::text::utf16_len;
use cboard_storage::graph::read::demoted_cursor;
use serde_json::{json, Value};
use std::collections::HashSet;

pub const BUDGET: usize = 24_000;
const NOTE_NODES: &str =
    "Result trimmed to fit the size budget; continue with nextCursor or narrow the query.";
const NOTE_EDGES: &str =
    "Edges omitted to fit the size budget; get_graph_node (nextEdgeCursor) pages a node's edges.";
const NOTE_BODY: &str =
    "A body was cut to fit the size budget; get_graph_node returns the full text.";

pub fn bytes(v: &Value) -> usize {
    v.to_string().len()
}

/// `text` cut to at most `max` UTF-16 units, never inside a surrogate pair.
pub fn cut_text(text: &str, max: usize) -> &str {
    if utf16_len(text) <= max {
        return text;
    }
    let (mut units, mut end) = (0, 0);
    for (i, c) in text.char_indices() {
        if units + c.len_utf16() > max {
            break;
        }
        units += c.len_utf16();
        end = i + c.len_utf8();
    }
    &text[..end]
}

fn wrapped(data: &Value) -> Value {
    json!({"untrusted": true, "notice": WRAPPER_NOTICE, "data": data})
}

pub fn fits_budget(data: &Value, budget: usize) -> bool {
    bytes(&wrapped(data)) <= budget
}

fn join_notice(parts: &[Option<&str>]) -> String {
    parts
        .iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

fn items<'a>(result: &'a Value, key: &str) -> &'a [Value] {
    result[key].as_array().map_or(&[], Vec::as_slice)
}

/// Keeps a `query_graph` result under [`BUDGET`] by dropping the largest tail of nodes (and the
/// edges that lose their endpoints) that does not fit. One node is always kept.
pub fn fit_budget(result: Value, incident_edges: bool, demoted: &HashSet<String>) -> Value {
    let nodes = items(&result, "nodes").to_vec();
    let edges = items(&result, "edges").to_vec();
    if nodes.is_empty() {
        return result;
    }
    let slack = bytes(&json!([NOTE_NODES, NOTE_EDGES, NOTE_BODY])) + 100;
    let mut shell = result.clone();
    shell["nodes"] = json!([]);
    shell["edges"] = json!([]);
    let fixed = bytes(&wrapped(&shell)) + slack;
    let mut node_size: Vec<usize> = nodes.iter().map(|n| bytes(n) + 1).collect();
    let edge_size: Vec<usize> = edges.iter().map(|e| bytes(e) + 1).collect();
    let id = |n: &Value| n["id"].as_str().unwrap_or_default().to_owned();
    let keep = |count: usize| -> Vec<usize> {
        let ids: HashSet<String> = nodes[..count].iter().map(id).collect();
        let has = |e: &Value, k: &str| e[k].as_str().is_some_and(|x| ids.contains(x));
        (0..edges.len())
            .filter(|&i| {
                let (f, t) = (has(&edges[i], "from"), has(&edges[i], "to"));
                if incident_edges {
                    f || t
                } else {
                    f && t
                }
            })
            .collect()
    };
    let total = |count: usize, kept: &[usize], node_size: &[usize]| {
        fixed
            + node_size[..count].iter().sum::<usize>()
            + kept.iter().map(|&i| edge_size[i]).sum::<usize>()
    };
    // The first check counts every edge, as the Node reader's result does.
    let every: Vec<usize> = (0..edges.len()).collect();
    if total(nodes.len(), &every, &node_size) <= BUDGET {
        return result;
    }
    // The longest prefix that fits (at least one node).
    let (mut lo, mut hi) = (1, nodes.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if total(mid, &keep(mid), &node_size) <= BUDGET {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut kept_nodes = nodes[..lo].to_vec();
    let dropped = lo < nodes.len();
    let all_edges = keep(lo);
    let mut kept_edges = all_edges.clone();
    // A single hub node can still be over budget: drop edges, then cut the body.
    while !kept_edges.is_empty() && total(lo, &kept_edges, &node_size) > BUDGET {
        kept_edges.pop();
    }
    let mut notes = vec![if dropped { NOTE_NODES } else { "" }];
    if kept_edges.len() < all_edges.len() {
        notes.push(NOTE_EDGES);
    }
    if total(lo, &kept_edges, &node_size) > BUDGET {
        let only = kept_nodes[0].clone();
        let mut body = only["body"].as_str().unwrap_or_default().to_owned();
        let mut cut = only.clone();
        while !body.is_empty() && total(lo, &kept_edges, &node_size) > BUDGET {
            body = cut_text(&body, body.encode_utf16().count() * 8 / 10).to_owned();
            cut = only.clone();
            cut["body"] = body.clone().into();
            cut["bodyTruncated"] = true.into();
            node_size[0] = bytes(&cut) + 1;
        }
        kept_nodes[0] = cut;
        notes.push(NOTE_BODY);
    }
    let mut out = result.clone();
    let last = kept_nodes.last().map(id).unwrap_or_default();
    out["nodes"] = Value::Array(kept_nodes);
    out["edges"] = Value::Array(kept_edges.iter().map(|&i| edges[i].clone()).collect());
    out["truncated"] = true.into();
    // Kept nodes that are missing edges: marked by the reader, or losing some here.
    let on_page: HashSet<String> = nodes[..lo].iter().map(id).collect();
    let lost = all_edges[kept_edges.len()..]
        .iter()
        .filter(|_| incident_edges)
        .flat_map(|&i| [&edges[i]["from"], &edges[i]["to"]]);
    let mut incomplete: Vec<&str> = Vec::new();
    for x in items(&result, "incompleteEdges").iter().chain(lost) {
        if let Some(x) = x.as_str() {
            if on_page.contains(x) && !incomplete.contains(&x) {
                incomplete.push(x);
            }
        }
    }
    if !incomplete.is_empty() {
        out["incompleteEdges"] = json!(incomplete);
    } else if let Some(o) = out.as_object_mut() {
        o.remove("incompleteEdges");
    }
    if dropped {
        out["nextCursor"] = if demoted.contains(&last) {
            demoted_cursor(&last).into()
        } else {
            last.into()
        };
    }
    let mut parts = vec![result["notice"].as_str()];
    parts.extend(notes.into_iter().map(Some));
    out["notice"] = join_notice(&parts).into();
    out
}

/// Cuts an oversized body last (None when nothing is left to cut).
pub type Shrink<'a> = &'a dyn Fn(&Value) -> Option<Value>;

/// What `fit_list` needs beyond the result: the array field, notice, and how to continue.
pub struct List<'a> {
    pub key: &'a str,
    pub notice: &'a str,
    pub cursor_field: Option<&'a str>,
    /// The reader's own continuation for a page that ends after its first `n` items.
    pub cursor_at: Option<&'a dyn Fn(usize) -> String>,
    pub shrink: Option<Shrink<'a>>,
}

/// Generalised [`fit_budget`] for the other reads: drops trailing items of `list.key` until the
/// wrapped result fits. One item is always kept.
pub fn fit_list(result: Value, list: &List<'_>) -> Value {
    fit_list_within(result, list, BUDGET)
}

/// [`fit_list`] for a result that must leave room for more around it.
fn fit_list_within(result: Value, list: &List<'_>, budget: usize) -> Value {
    let fits = |r: &Value| fits_budget(r, budget);
    if fits(&result) {
        return result;
    }
    let all = items(&result, list.key).to_vec();
    let prior = result["notice"].as_str();
    let page = |n: usize| -> Value {
        if n >= all.len() {
            return result.clone();
        }
        let mut r = result.clone();
        r[list.key] = Value::Array(all[..n].to_vec());
        r["truncated"] = true.into();
        if let (Some(field), Some(at)) = (list.cursor_field, list.cursor_at) {
            if n > 0 {
                r[field] = at(n).into();
            }
        }
        r["notice"] = join_notice(&[prior, Some(list.notice)]).into();
        r
    };
    let (mut lo, mut hi) = (all.len().min(1), all.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&page(mid)) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let kept = page(lo);
    let mut out = kept.clone();
    let mut shrunk = false;
    while !fits(&out) {
        match list.shrink.and_then(|s| s(&out)) {
            Some(next) => {
                out = next;
                shrunk = true;
            }
            None => break,
        }
    }
    if !shrunk {
        return kept;
    }
    out["truncated"] = true.into();
    out["notice"] = join_notice(&[out["notice"].as_str(), Some(NOTE_BODY)]).into();
    out
}

/// One `get_graph_node` result under `budget`: trailing edges are dropped, then the body is cut.
pub fn fit_node(result: Value, budget: usize) -> Value {
    let ids: Vec<String> = items(&result, "edges")
        .iter()
        .map(|e| e["id"].as_str().unwrap_or_default().to_owned())
        .collect();
    let at = |n: usize| ids.get(n - 1).cloned().unwrap_or_default();
    let list = List {
        key: "edges",
        notice:
            "Edges trimmed to fit the size budget; continue with nextEdgeCursor as edge_cursor.",
        cursor_field: Some("nextEdgeCursor"),
        cursor_at: Some(&at),
        shrink: Some(&shrink_node_body),
    };
    fit_list_within(result, &list, budget)
}

/// Several `get_graph_node` results under [`BUDGET`]: the longest prefix that fits, at least one.
/// The ids of the nodes left out are in `remaining`, to ask for again.
pub fn fit_nodes(result: Value) -> Value {
    let all = items(&result, "nodes").to_vec();
    let ids: Vec<Value> = all.iter().map(|n| n["node"]["id"].clone()).collect();
    let page = |nodes: &[Value], remaining: &[Value]| json!({"nodes": nodes, "notFound": result["notFound"], "truncated": !remaining.is_empty(), "remaining": remaining});
    let room = BUDGET.saturating_sub(bytes(&page(&[], &ids)));
    let mut kept: Vec<Value> = Vec::new();
    for node in all {
        kept.push(fit_node(node, room));
        if kept.len() > 1 && !fits_budget(&page(&kept, &ids[kept.len()..]), BUDGET) {
            kept.pop();
            break;
        }
    }
    page(&kept, &ids[kept.len()..])
}

/// `get_graph_node`'s shrink: cuts the body of `result.node` by a fifth per call.
pub fn shrink_node_body(result: &Value) -> Option<Value> {
    let body = result["node"]["body"].as_str().filter(|b| !b.is_empty())?;
    let mut out = result.clone();
    out["node"]["body"] = cut_text(body, utf16_len(body) * 8 / 10).into();
    out["node"]["bodyTruncated"] = true.into();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_graph_cut_text_keeps_surrogate_pairs() {
        assert_eq!(cut_text("abcdef", 3), "abc");
        assert_eq!(cut_text("abc", 3), "abc");
        // U+1F600 is two UTF-16 units: a cut inside it drops the whole character.
        assert_eq!(cut_text("a😀b", 2), "a");
        assert_eq!(cut_text("a😀b", 3), "a😀");
        assert_eq!(cut_text("abc", 0), "");
    }

    fn node(i: usize, body: usize) -> Value {
        json!({"id": format!("n{i}"), "body": "x".repeat(body)})
    }

    #[test]
    fn mcp_graph_fit_budget_marks_the_cursor_of_a_demoted_node() {
        let id = |i: usize| format!("019a4000-0000-7000-8000-{i:012}");
        let nodes: Vec<Value> = (0..40)
            .map(|i| json!({"id": id(i), "body": "x".repeat(1000)}))
            .collect();
        let demoted: HashSet<String> = (0..40).map(id).collect();
        let r = json!({"nodes": nodes, "edges": [], "truncated": false});
        let out = fit_budget(r, false, &demoted);
        let last = id(out["nodes"].as_array().unwrap().len() - 1);
        assert_eq!(out["nextCursor"], format!("1:{last}"));
    }

    #[test]
    fn mcp_graph_fit_budget_drops_the_tail_and_continues() {
        let nodes: Vec<Value> = (0..40).map(|i| node(i, 1000)).collect();
        let edges = json!([
            {"id": "e0", "from": "n0", "to": "n1"},
            {"id": "e1", "from": "n0", "to": "n39"},
        ]);
        let r = json!({"nodes": nodes, "edges": edges, "revision": 1, "truncated": false});
        let out = fit_budget(r.clone(), false, &HashSet::new());
        let kept = out["nodes"].as_array().unwrap().len();
        assert!((1..40).contains(&kept), "{kept}");
        assert_eq!(out["truncated"], true);
        assert_eq!(out["nextCursor"], format!("n{}", kept - 1));
        assert_eq!(out["edges"].as_array().unwrap().len(), 1, "n39 was dropped");
        assert!(fits_budget(&out, BUDGET + 600), "{}", bytes(&out));
        // Small results come back untouched.
        let small = json!({"nodes": [node(0, 10)], "edges": [], "revision": 1});
        assert_eq!(fit_budget(small.clone(), false, &HashSet::new()), small);
    }

    #[test]
    fn mcp_graph_fit_budget_names_a_node_that_lost_edges() {
        let edges: Vec<Value> = (0..400)
            .map(|i| json!({"id": format!("e{i}"), "from": "n0", "to": "n1", "pad": "y".repeat(100)}))
            .collect();
        let r = json!({"nodes": [node(0, 10)], "edges": edges, "revision": 1});
        let out = fit_budget(r.clone(), true, &HashSet::new());
        assert_eq!(out["incompleteEdges"], json!(["n0"]));
        let plain = fit_budget(r.clone(), false, &HashSet::new());
        assert!(plain.get("incompleteEdges").is_none());
        // A reader's own mark survives a trim, for the nodes still on the page.
        let nodes: Vec<Value> = (0..40).map(|i| node(i, 1000)).collect();
        let r = json!({"nodes": nodes, "edges": [], "incompleteEdges": ["n0", "n39"]});
        let out = fit_budget(r, true, &HashSet::new());
        assert_eq!(out["incompleteEdges"], json!(["n0"]));
    }

    #[test]
    fn mcp_graph_fit_budget_cuts_one_huge_body() {
        let r = json!({"nodes": [node(0, 60_000)], "edges": [], "revision": 1});
        let out = fit_budget(r, false, &HashSet::new());
        assert_eq!(out["nodes"][0]["bodyTruncated"], true);
        assert!(out["notice"].as_str().unwrap().contains("body was cut"));
        assert!(fits_budget(&out, BUDGET + 600));
    }

    #[test]
    fn mcp_graph_fit_list_pages_with_the_readers_cursor() {
        let edges: Vec<Value> = (0..200)
            .map(|i| json!({"id": format!("e{i}"), "pad": "y".repeat(300)}))
            .collect();
        let r = json!({"edges": edges, "revision": 3});
        let at = |n: usize| format!("e{}", n - 1);
        let out = fit_list(
            r,
            &List {
                key: "edges",
                notice: "trimmed",
                cursor_field: Some("nextCursor"),
                cursor_at: Some(&at),
                shrink: None,
            },
        );
        let kept = out["edges"].as_array().unwrap().len();
        assert!((1..200).contains(&kept));
        assert_eq!(out["nextCursor"], format!("e{}", kept - 1));
        assert_eq!(out["truncated"], true);
        assert_eq!(out["notice"], "trimmed");
        assert!(fits_budget(&out, BUDGET));
    }

    #[test]
    fn mcp_graph_fit_list_shrinks_a_node_body_last() {
        let r = json!({"node": {"id": "n", "body": "z".repeat(40_000)}, "edges": [], "truncated": false});
        let out = fit_list(
            r,
            &List {
                key: "edges",
                notice: "trimmed",
                cursor_field: None,
                cursor_at: None,
                shrink: Some(&shrink_node_body),
            },
        );
        assert_eq!(out["node"]["bodyTruncated"], true);
        assert_eq!(out["truncated"], true);
        assert!(fits_budget(&out, BUDGET));
    }
}
