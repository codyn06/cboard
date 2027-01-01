//! chunks / reconcile scenarios (ported from tests/unit/code-context*.test.ts) against a local
//! in-memory graph mock.
mod api_support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use api_support::*;
use cboard_context::api::{chunks, reconcile, ApiError, ContextApiOptions, BATCH_ITEMS};
use cboard_context::model::{Contribution, EdgeInput, NodeInput, RemoteNode, Snapshot};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn envelope(nodes: &[NodeInput]) -> Contribution {
    Contribution {
        contribution_id: "fixture".into(),
        nodes: nodes.to_vec(),
        ..Contribution::default()
    }
}

#[test]
fn chunks_bound_item_counts_and_serialized_utf8_bytes() {
    let nodes: Vec<NodeInput> = (0..430)
        .map(|i| NodeInput {
            body: "é".repeat(4000),
            ..node(&i.to_string())
        })
        .collect();
    let groups = chunks(&nodes, envelope, BATCH_ITEMS).unwrap();
    assert_eq!(groups.concat(), nodes);
    for group in &groups {
        assert!(group.len() <= BATCH_ITEMS);
        assert!(serde_json::to_vec(&envelope(group)).unwrap().len() <= 200_000);
    }
    let huge = [NodeInput {
        body: "x".repeat(200_000),
        ..node("huge")
    }];
    assert_eq!(
        chunks(&huge, envelope, BATCH_ITEMS)
            .unwrap_err()
            .to_string(),
        "Single contribution item exceeds 200KB"
    );
}

#[test]
fn chunks_leave_room_for_server_defaults() {
    let nodes: Vec<NodeInput> = (0..600)
        .map(|i| NodeInput {
            body: "x".repeat(900),
            ..node(&i.to_string())
        })
        .collect();
    for group in chunks(&nodes, envelope, BATCH_ITEMS).unwrap() {
        let mut parsed = serde_json::to_value(envelope(&group)).unwrap();
        for n in parsed["nodes"].as_array_mut().unwrap() {
            n["aliases"] = json!([]);
        }
        assert!(parsed.to_string().len() <= 200_000);
    }
}

/// An in-memory graph speaking just enough of the REST + MCP surface for reconcile.
#[derive(Default)]
struct Graph {
    nodes: Vec<Value>,
    edges: Vec<Value>,
    submitted: Vec<Value>,
    /// Scripted submit failures, consumed front to back.
    failures: Vec<Resp>,
    recorded: bool,
    queries: Vec<HashMap<String, String>>,
}

fn remote(n: &NodeInput, id: &str, revision: i64, lifecycle: &str) -> Value {
    let mut v = serde_json::to_value(n).unwrap();
    v["id"] = json!(id);
    v["revision"] = json!(revision);
    v["lifecycle"] = json!(lifecycle);
    v
}

fn graph_resp(graph: &Arc<Mutex<Graph>>, req: &Req) -> Resp {
    let mut g = graph.lock().unwrap();
    if req.path().ends_with("/mcp") {
        return match req.tool().as_deref() {
            Some("submit_contribution") => {
                let contribution = req.contribution();
                g.submitted.push(contribution.clone());
                if !g.failures.is_empty() {
                    return g.failures.remove(0);
                }
                applied(&contribution)
            }
            Some("get_contribution_status") => {
                if g.recorded {
                    mcp_data(json!({"status": "applied"}))
                } else {
                    mcp_tool_error("NOT_FOUND")
                }
            }
            other => panic!("unexpected tool {other:?}"),
        };
    }
    let q = req.query();
    g.queries.push(q.clone());
    let inactive = q.contains_key("include_inactive");
    let since: i64 = q.get("since").map_or(0, |s| s.parse().unwrap());
    let visible = |v: &&Value| {
        (inactive || v["lifecycle"] == "active") && v["revision"].as_i64().unwrap() > since
    };
    if req.path().ends_with("/edges") {
        let edges: Vec<&Value> = g.edges.iter().filter(visible).collect();
        return Resp::json(
            200,
            json!({"edges": edges, "truncated": false, "revision": 1}),
        );
    }
    let nodes: Vec<&Value> = g
        .nodes
        .iter()
        .filter(visible)
        .filter(|n| q.get("namespace").is_none_or(|ns| n["namespace"] == *ns))
        .filter(|n| q.get("client_key").is_none_or(|k| n["clientKey"] == *k))
        .filter(|n| {
            q.get("types")
                .is_none_or(|t| t.split(',').any(|t| n["type"] == t))
        })
        .collect();
    Resp::json(
        200,
        json!({"nodes": nodes, "edges": [], "truncated": false, "revision": 1}),
    )
}

async fn mock_graph(graph: Graph) -> (Mock, Arc<Mutex<Graph>>) {
    let graph = Arc::new(Mutex::new(graph));
    let shared = graph.clone();
    (serve(move |req| graph_resp(&shared, req)).await, graph)
}

fn fresh(n: usize) -> Snapshot {
    Snapshot {
        nodes: (0..n).map(|i| node(&format!("k{i}"))).collect(),
        edges: vec![],
    }
}

async fn run(mock: &Mock, snapshot: &Snapshot) -> Result<usize, ApiError> {
    reconcile(
        &api(mock),
        snapshot,
        "fixture",
        true,
        &HashMap::new(),
        &HashMap::new(),
    )
    .await
    .map(|r| r.contributions)
}

fn node_counts(graph: &Arc<Mutex<Graph>>) -> Vec<usize> {
    graph
        .lock()
        .unwrap()
        .submitted
        .iter()
        .map(|c| c["nodes"].as_array().unwrap().len())
        .collect()
}

#[tokio::test]
async fn a_500_batch_is_retried_once_as_two_halves() {
    let (mock, graph) = mock_graph(Graph {
        failures: vec![Resp::status(500)],
        ..Graph::default()
    })
    .await;
    assert_eq!(run(&mock, &fresh(10)).await.unwrap(), 2);
    assert_eq!(node_counts(&graph), [10, 5, 5]);
}

#[tokio::test]
async fn an_internal_tool_error_statement_timeout_is_retried_as_halves() {
    let (mock, graph) = mock_graph(Graph {
        failures: vec![mcp_tool_error("INTERNAL")],
        ..Graph::default()
    })
    .await;
    run(&mock, &fresh(10)).await.unwrap();
    assert_eq!(node_counts(&graph), [10, 5, 5]);
}

#[tokio::test]
async fn an_internal_failure_of_a_one_item_batch_is_not_retried() {
    let (mock, graph) = mock_graph(Graph {
        failures: vec![mcp_tool_error("INTERNAL")],
        ..Graph::default()
    })
    .await;
    let error = run(&mock, &fresh(1)).await.unwrap_err();
    assert!(error.to_string().contains("INTERNAL"));
    assert_eq!(node_counts(&graph), [1]);
}

#[tokio::test]
async fn it_stops_when_a_half_fails_again() {
    let failures = vec![Resp::status(500), Resp::status(500)];
    let (mock, graph) = mock_graph(Graph {
        failures,
        ..Graph::default()
    })
    .await;
    assert_eq!(
        run(&mock, &fresh(10)).await.unwrap_err().to_string(),
        "Graph HTTP 500"
    );
    assert_eq!(node_counts(&graph), [10, 5]);
}

#[tokio::test]
async fn a_4xx_or_an_already_recorded_batch_is_not_retried() {
    let (mock, graph) = mock_graph(Graph {
        failures: vec![Resp::status(403)],
        ..Graph::default()
    })
    .await;
    assert_eq!(
        run(&mock, &fresh(10)).await.unwrap_err().to_string(),
        "Graph HTTP 403"
    );
    assert_eq!(node_counts(&graph), [10]);
    let (mock, graph) = mock_graph(Graph {
        failures: vec![Resp::status(502)],
        recorded: true,
        ..Graph::default()
    })
    .await;
    assert_eq!(
        run(&mock, &fresh(10)).await.unwrap_err().to_string(),
        "Graph HTTP 502"
    );
    assert_eq!(node_counts(&graph), [10]);
}

fn contains_edge(from: &str, to: &str) -> EdgeInput {
    EdgeInput {
        edge_type: "contains".into(),
        from: from.into(),
        to: to.into(),
        provenance: vec![location()],
        derivation: "extracted".into(),
        properties: Default::default(),
    }
}

#[tokio::test]
async fn it_revises_changes_supersedes_missing_entities_and_wires_new_edges() {
    let existing = ["same", "changed", "removed"]
        .iter()
        .enumerate()
        .map(|(i, k)| remote(&node(k), &format!("id{i}"), 3, "active"))
        .collect();
    let (mock, graph) = mock_graph(Graph {
        nodes: existing,
        ..Graph::default()
    })
    .await;
    let snapshot = Snapshot {
        nodes: vec![
            node("same"),
            NodeInput {
                body: "updated".into(),
                ..node("changed")
            },
            node("fresh"),
        ],
        edges: vec![contains_edge("same", "fresh")],
    };
    run(&mock, &snapshot).await.unwrap();
    let submitted = graph.lock().unwrap().submitted.clone();
    let new_nodes: Vec<&str> = submitted
        .iter()
        .flat_map(|c| c["nodes"].as_array().unwrap())
        .map(|n| n["clientKey"].as_str().unwrap())
        .collect();
    assert_eq!(new_nodes, ["fresh"]);
    let revisions: Vec<&Value> = submitted
        .iter()
        .flat_map(|c| c["revisions"].as_array().unwrap())
        .collect();
    assert_eq!(revisions.len(), 2);
    let gone = revisions.iter().find(|r| r["nodeId"] == "id2").unwrap();
    assert_eq!(
        (
            gone["expectedRevision"].as_i64(),
            gone["lifecycle"].as_str()
        ),
        (Some(3), Some("superseded"))
    );
    assert_eq!(gone["provenance"], json!([location()]));
    let changed = revisions.iter().find(|r| r["nodeId"] == "id1").unwrap();
    assert_eq!(
        (changed["body"].as_str(), changed["lifecycle"].as_str()),
        (Some("updated"), Some("active"))
    );
    let edge = submitted
        .iter()
        .flat_map(|c| c["edges"].as_array().unwrap())
        .next()
        .unwrap();
    assert_eq!(
        (edge["from"].as_str(), edge["to"].as_str()),
        (Some("id0"), Some("new-fresh"))
    );
    assert_eq!(edge["properties"]["contextNamespace"], "fixture");
}

#[tokio::test]
async fn an_unchanged_snapshot_submits_nothing_and_only_a_commit_change_is_not_a_change() {
    let (mock, graph) = mock_graph(Graph {
        nodes: vec![remote(&node("same"), "id", 1, "active")],
        ..Graph::default()
    })
    .await;
    assert_eq!(
        run(
            &mock,
            &Snapshot {
                nodes: vec![node("same")],
                edges: vec![]
            }
        )
        .await
        .unwrap(),
        0
    );
    let mut moved = node("same");
    moved.provenance[0].commit = "b".repeat(40);
    assert_eq!(
        run(
            &mock,
            &Snapshot {
                nodes: vec![moved.clone()],
                edges: vec![]
            }
        )
        .await
        .unwrap(),
        0
    );
    // ... but a repository node keeps the commit for the lag brief
    let repo = |commit: &str| {
        let mut n = NodeInput {
            node_type: "repository".into(),
            ..node("repo")
        };
        n.provenance[0].commit = commit.into();
        n
    };
    graph
        .lock()
        .unwrap()
        .nodes
        .push(remote(&repo(&"a".repeat(40)), "rid", 1, "active"));
    assert_eq!(
        run(
            &mock,
            &Snapshot {
                nodes: vec![repo(&"c".repeat(40))],
                edges: vec![]
            }
        )
        .await
        .unwrap(),
        1
    );
    assert!(graph.lock().unwrap().submitted[0]["revisions"][0]["nodeId"] == "rid");
}

#[tokio::test]
async fn a_returned_contribution_stops_before_dependent_edges() {
    let returned =
        mcp_data(json!({"status": "returned", "conflicts": [{"code": "stale"}], "nodeIds": []}));
    let (mock, graph) = mock_graph(Graph {
        failures: vec![returned],
        ..Graph::default()
    })
    .await;
    let snapshot = Snapshot {
        nodes: vec![node("fresh")],
        edges: vec![contains_edge("fresh", "fresh")],
    };
    let error = run(&mock, &snapshot).await.unwrap_err();
    assert!(
        error.to_string().contains("batch applied nothing"),
        "{error}"
    );
    assert_eq!(graph.lock().unwrap().submitted.len(), 1);
}

#[tokio::test]
async fn a_revived_node_is_revised_active_and_many_absent_keys_use_the_types_scan() {
    let (mock, graph) = mock_graph(Graph {
        nodes: vec![remote(&node("old"), "id9", 2, "superseded")],
        ..Graph::default()
    })
    .await;
    run(
        &mock,
        &Snapshot {
            nodes: vec![node("old")],
            edges: vec![],
        },
    )
    .await
    .unwrap();
    let submitted = graph.lock().unwrap().submitted.clone();
    assert_eq!(submitted.len(), 1);
    assert_eq!(
        (
            submitted[0]["revisions"][0]["nodeId"].as_str(),
            submitted[0]["revisions"][0]["lifecycle"].as_str()
        ),
        (Some("id9"), Some("active"))
    );
    assert!(graph
        .lock()
        .unwrap()
        .queries
        .iter()
        .any(|q| q.get("client_key").map(String::as_str) == Some("old")));

    let (mock, graph) = mock_graph(Graph::default()).await;
    run(&mock, &fresh(60)).await.unwrap();
    let queries = graph.lock().unwrap().queries.clone();
    assert!(queries.iter().all(|q| !q.contains_key("client_key")));
    assert!(queries
        .iter()
        .any(|q| q.get("types").map(String::as_str) == Some("symbol")));
}

#[tokio::test]
async fn ambiguous_legacy_keys_are_refused_and_adopted_nodes_are_revised_in_place() {
    let mut other = node("dup");
    other.namespace = "elsewhere".into();
    let nodes = vec![
        remote(&other, "a", 1, "active"),
        remote(&other, "b", 1, "active"),
    ];
    let (mock, _g) = mock_graph(Graph {
        nodes,
        ..Graph::default()
    })
    .await;
    let error = run(
        &mock,
        &Snapshot {
            nodes: vec![node("dup")],
            edges: vec![],
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "Ambiguous client key dup");

    let (mock, graph) = mock_graph(Graph::default()).await;
    let hand: RemoteNode = serde_json::from_value(remote(
        &NodeInput {
            namespace: "manual".into(),
            body: "hand".into(),
            ..node("adopt")
        },
        "hid",
        4,
        "active",
    ))
    .unwrap();
    let adopted = HashMap::from([("adopt".to_string(), hand)]);
    let snapshot = Snapshot {
        nodes: vec![node("adopt")],
        edges: vec![],
    };
    let n = reconcile(
        &api(&mock),
        &snapshot,
        "fixture",
        true,
        &HashMap::new(),
        &adopted,
    )
    .await
    .unwrap()
    .contributions;
    assert_eq!(n, 1);
    let sent = graph.lock().unwrap().submitted[0].clone();
    assert_eq!(
        (
            sent["revisions"][0]["nodeId"].as_str(),
            sent["revisions"][0]["expectedRevision"].as_i64()
        ),
        (Some("hid"), Some(4))
    );
    assert!(sent["nodes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn edges_are_merged_superseded_and_unresolved_endpoints_fail() {
    let ids = |k: &str| format!("id-{k}");
    let nodes = vec![
        remote(&node("a"), &ids("a"), 1, "active"),
        remote(&node("b"), &ids("b"), 1, "active"),
    ];
    let mut stale_props = serde_json::Map::new();
    stale_props.insert("contextNamespace".into(), json!("fixture"));
    let stale = |id: &str, to: &str| {
        let mut e = serde_json::to_value(EdgeInput {
            properties: stale_props.clone(),
            ..contains_edge("id-a", to)
        })
        .unwrap();
        e["id"] = json!(id);
        e["revision"] = json!(2);
        e["lifecycle"] = json!("active");
        e
    };
    let edges = vec![stale("e-gone", "id-b"), stale("e-keep", "id-a")];
    let (mock, graph) = mock_graph(Graph {
        nodes,
        edges,
        ..Graph::default()
    })
    .await;
    let mut second = contains_edge("a", "a");
    second.provenance[0].start_line = 5;
    second.provenance[0].end_line = 9;
    let snapshot = Snapshot {
        nodes: vec![node("a"), node("b")],
        edges: vec![contains_edge("a", "a"), second],
    };
    run(&mock, &snapshot).await.unwrap();
    let submitted = graph.lock().unwrap().submitted.clone();
    let rev = submitted
        .iter()
        .flat_map(|c| c["edgeRevisions"].as_array().unwrap().clone())
        .collect::<Vec<_>>();
    let by_id = |id: &str| rev.iter().find(|r| r["edgeId"] == id).cloned();
    assert_eq!(by_id("e-gone").unwrap()["lifecycle"], "superseded");
    // the kept edge only has its provenance widened: one merged locator per source file
    let kept = by_id("e-keep").unwrap();
    assert_eq!(kept["lifecycle"], "active");
    assert_eq!(
        (
            kept["provenance"][0]["startLine"].as_i64(),
            kept["provenance"][0]["endLine"].as_i64()
        ),
        (Some(1), Some(9))
    );
    assert_eq!(kept["provenance"].as_array().unwrap().len(), 1);
    assert!(submitted
        .iter()
        .all(|c| c["edges"].as_array().unwrap().is_empty()));

    let (mock, _g) = mock_graph(Graph::default()).await;
    let bad = Snapshot {
        nodes: vec![node("a")],
        edges: vec![contains_edge("a", "ghost")],
    };
    assert_eq!(
        run(&mock, &bad).await.unwrap_err().to_string(),
        "Unresolved edge endpoint"
    );
}

#[tokio::test]
async fn the_digest_hashes_the_snapshot_json_and_anchors_resolve_edges() {
    let (mock, graph) = mock_graph(Graph::default()).await;
    let snapshot = Snapshot {
        nodes: vec![node("a")],
        edges: vec![contains_edge("a", "anchored")],
    };
    let anchors = HashMap::from([("anchored".to_string(), "anchor-id".to_string())]);
    let done = reconcile(
        &api(&mock),
        &snapshot,
        "fixture",
        true,
        &anchors,
        &HashMap::new(),
    )
    .await
    .unwrap();
    let expected: String = Sha256::digest(serde_json::to_string(&snapshot).unwrap().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(done.digest, expected);
    assert_eq!(done.digest.len(), 64);
    let submitted = graph.lock().unwrap().submitted.clone();
    assert_eq!(submitted[1]["edges"][0]["to"], "anchor-id");
}

#[tokio::test]
async fn one_run_gives_up_at_the_overall_deadline() {
    let mock = serve(|_| {
        Resp::json(
            200,
            json!({"nodes": [], "edges": [], "truncated": false, "revision": 1}),
        )
        .delayed(Duration::from_secs(60))
    })
    .await;
    let options = ContextApiOptions {
        deadline: Some(Duration::from_millis(300)),
        ..ContextApiOptions::default()
    };
    let started = std::time::Instant::now();
    let error = reconcile(
        &api_with(&mock, options),
        &fresh(1),
        "fixture",
        true,
        &HashMap::new(),
        &HashMap::new(),
    )
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("Reconcile gave up: it did not finish within"),
        "{error}"
    );
    // Shared by issues sync, which has no --timeout: only cboard sync and docs sync add that hint.
    assert!(!error.to_string().contains("--timeout"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(30));
}
