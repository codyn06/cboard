//! An in-memory graph server for the docs and issues tests: just enough of the REST read routes and
//! the MCP `submit_contribution` tool for `reconcile`, bound to 127.0.0.1 by the api_support mock.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::api_support::{mcp_data, mcp_tool_error, serve, Mock, Req, Resp};

#[derive(Default)]
pub struct State {
    pub nodes: Vec<Value>,
    pub edges: Vec<Value>,
    pub submits: usize,
    seq: usize,
}

#[derive(Clone)]
pub struct Graph {
    pub state: Arc<Mutex<State>>,
    pub mock: Arc<Mock>,
}

fn matches(node: &Value, query: &std::collections::HashMap<String, String>) -> bool {
    let field = |k: &str| node.get(k).and_then(Value::as_str).unwrap_or("");
    let include_inactive = query.get("include_inactive").is_some_and(|v| v == "true");
    (include_inactive || field("lifecycle") == "active")
        && query
            .get("namespace")
            .is_none_or(|n| field("namespace") == n)
        && query
            .get("client_key")
            .is_none_or(|k| field("clientKey") == k)
        && query
            .get("types")
            .is_none_or(|t| t.split(',').any(|t| t == field("type")))
}

fn apply(state: &mut State, c: &Value) -> Value {
    state.submits += 1;
    let mut node_ids = Vec::new();
    for n in c["nodes"].as_array().into_iter().flatten() {
        state.seq += 1;
        let id = format!("n{}", state.seq);
        let mut node = n.clone();
        node["id"] = json!(id);
        node["revision"] = json!(1);
        node["lifecycle"] = json!("active");
        state.nodes.push(node);
        node_ids.push(id);
    }
    for r in c["revisions"].as_array().into_iter().flatten() {
        let id = r["nodeId"].as_str().unwrap();
        let node = state
            .nodes
            .iter_mut()
            .find(|n| n["id"] == id)
            .expect("unknown node");
        for key in [
            "title",
            "body",
            "status",
            "properties",
            "provenance",
            "derivation",
            "lifecycle",
        ] {
            if let Some(v) = r.get(key) {
                node[key] = v.clone();
            }
        }
        node["revision"] = json!(node["revision"].as_i64().unwrap() + 1);
    }
    for e in c["edges"].as_array().into_iter().flatten() {
        state.seq += 1;
        let mut edge = e.clone();
        edge["id"] = json!(format!("e{}", state.seq));
        edge["revision"] = json!(1);
        edge["lifecycle"] = json!("active");
        state.edges.push(edge);
    }
    for r in c["edgeRevisions"].as_array().into_iter().flatten() {
        let id = r["edgeId"].as_str().unwrap();
        let edge = state
            .edges
            .iter_mut()
            .find(|e| e["id"] == id)
            .expect("unknown edge");
        edge["lifecycle"] = r["lifecycle"].clone();
        edge["revision"] = json!(edge["revision"].as_i64().unwrap() + 1);
    }
    json!({"status": "applied", "conflicts": [], "nodeIds": node_ids, "edgeIds": [], "graphRevision": 2})
}

pub async fn graph() -> Graph {
    let state: Arc<Mutex<State>> = Arc::default();
    let shared = state.clone();
    let mock = serve(move |req: &Req| {
        let mut state = shared.lock().unwrap();
        let path = req.path().to_string();
        if path.ends_with("/mcp") {
            return match req.tool().as_deref() {
                Some("submit_contribution") => mcp_data(apply(&mut state, &req.contribution())),
                _ => mcp_tool_error("NOT_FOUND"),
            };
        }
        let query = req.query();
        if path.ends_with("/query") {
            let nodes: Vec<&Value> = state.nodes.iter().filter(|n| matches(n, &query)).collect();
            return Resp::json(
                200,
                json!({"nodes": nodes, "edges": [], "revision": 1, "truncated": false}),
            );
        }
        if path.ends_with("/edges") {
            let ns = query.get("namespace").map(String::as_str);
            let edges: Vec<&Value> = state
                .edges
                .iter()
                .filter(|e| {
                    e["lifecycle"] == "active"
                        && ns.is_none_or(|ns| e["properties"]["contextNamespace"] == ns)
                })
                .collect();
            return Resp::json(
                200,
                json!({"edges": edges, "revision": 1, "truncated": false}),
            );
        }
        Resp::json(200, json!({"edges": [], "truncated": false}))
    })
    .await;
    Graph {
        state,
        mock: Arc::new(mock),
    }
}

/// A server that answers every request with this HTTP status.
pub async fn graph_status(status: u16) -> Graph {
    let mock = serve(move |_| Resp::status(status)).await;
    Graph {
        state: Arc::default(),
        mock: Arc::new(mock),
    }
}

/// A node as the server returns it.
pub fn remote_node(id: &str, client_key: &str, namespace: &str, node_type: &str) -> Value {
    json!({
        "id": id,
        "revision": 1,
        "lifecycle": "active",
        "clientKey": client_key,
        "namespace": namespace,
        "type": node_type,
        "title": client_key,
        "body": "",
        "properties": {},
        "provenance": [],
        "derivation": "extracted",
    })
}

impl Graph {
    pub fn api(&self) -> cboard_context::api::ContextApi {
        crate::api_support::api(&self.mock)
    }
    pub fn push_node(&self, node: Value) {
        self.state.lock().unwrap().nodes.push(node);
    }
    pub fn nodes(&self) -> Vec<Value> {
        self.state.lock().unwrap().nodes.clone()
    }
    pub fn edges(&self) -> Vec<Value> {
        self.state.lock().unwrap().edges.clone()
    }
    pub fn push_edge(&self, edge: Value) {
        self.state.lock().unwrap().edges.push(edge);
    }
    pub fn submits(&self) -> usize {
        self.state.lock().unwrap().submits
    }
    /// Mutates the stored node with this id.
    pub fn update_node(&self, id: &str, f: impl FnOnce(&mut Map<String, Value>)) {
        let mut state = self.state.lock().unwrap();
        let node = state.nodes.iter_mut().find(|n| n["id"] == id).unwrap();
        f(node.as_object_mut().unwrap());
    }
    pub fn node(&self, id: &str) -> Value {
        self.nodes().into_iter().find(|n| n["id"] == id).unwrap()
    }
    pub fn active_edges(&self, edge_type: &str) -> Vec<Value> {
        self.edges()
            .into_iter()
            .filter(|e| e["type"] == edge_type && e["lifecycle"] == "active")
            .collect()
    }
}

// --- issues helpers ----------------------------------------------------------------------------

use std::collections::HashMap;

use cboard_context::cache::HeadStore;
use cboard_context::extract::Identity;
use cboard_context::issues::{GithubIssue, IssueSource, Label, SyncError};

pub const REPO: &str = "https://github.com/acme/widgets.git";
pub const CODE_NS: &str = "code:abc";

pub fn identity() -> Identity {
    Identity {
        repo: REPO.into(),
        commit: "a".repeat(40),
        namespace: CODE_NS.into(),
    }
}

/// A graph holding only the code sync's repository node (id `repo-node`) and `files` (ids `file-<path>`).
pub async fn code_graph(files: &[&str]) -> Graph {
    let g = graph().await;
    let mut repo = remote_node("repo-node", &format!("{CODE_NS}:."), CODE_NS, "repository");
    repo["provenance"] = json!([{
        "kind": "repo", "repo": REPO, "commit": "a".repeat(40), "path": ".", "startLine": 1, "endLine": 1
    }]);
    g.push_node(repo);
    for p in files {
        g.push_node(remote_node(
            &format!("file-{p}"),
            &format!("{CODE_NS}:{p}"),
            CODE_NS,
            "file",
        ));
    }
    g
}

pub fn issue(n: u64) -> GithubIssue {
    GithubIssue {
        number: n,
        title: format!("Issue {n}"),
        body: Some(format!("  body {n}  \n")),
        state: "open".into(),
        html_url: format!("https://github.com/acme/widgets/issues/{n}"),
        labels: Some(vec![
            Label::Object {
                name: Some("bug".into()),
            },
            Label::Name("triage".into()),
        ]),
        ..GithubIssue::default()
    }
}

pub fn closed(n: u64) -> GithubIssue {
    GithubIssue {
        state: "closed".into(),
        labels: Some(vec![]),
        updated_at: Some("2026-11-01T00:00:00Z".into()),
        body: None,
        ..issue(n)
    }
}

/// A source that always lists these issues.
pub fn fixed(issues: Vec<GithubIssue>) -> impl IssueSource {
    move |_request| {
        let issues = issues.clone();
        async move { Ok::<_, SyncError>(issues) }
    }
}

/// An in-memory head store.
#[derive(Default)]
pub struct Mem(pub std::sync::Mutex<HashMap<String, String>>);

impl HeadStore for Mem {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().unwrap().get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) -> std::io::Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
}
