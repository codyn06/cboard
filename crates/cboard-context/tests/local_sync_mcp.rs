//! Local sync against a real in-process cboard server (TempDir database): tokenless MCP writes and
//! session-cookie REST reads. Nothing here touches a user's database.
mod api_support;

use std::sync::Arc;

use api_support::{location, node};
use cboard_context::api::{reconcile, ContextApi, ContextApiOptions, Token};
use cboard_context::model::{Contribution, EdgeInput};
use cboard_context::model::{NodeInput, Snapshot};
use cboard_core::seams::{Clock, SystemClock, SystemIdGen};
use cboard_server::{build_app_with_state, ensure_local_user, migrate_all, ServerConfig};
use cboard_storage::Db;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub struct LocalServer {
    pub url: String,
    pub project: String,
    pub db: Arc<Db>,
    pub user: String,
    pub state: Arc<cboard_server::app::AppState>,
    _dir: cboard_testdir::TempDir,
}

impl LocalServer {
    /// A server over a fresh TempDir database with one private project, opened as the active one.
    pub async fn start() -> Self {
        let dir = cboard_testdir::tempdir().unwrap();
        let db = Db::open(dir.path().join("t.db")).unwrap();
        migrate_all(&db).unwrap();
        let user = ensure_local_user(&db, &SystemIdGen, SystemClock.now()).unwrap();
        let db = Arc::new(db);
        let project = cboard_storage::projects::create(
            &db,
            &SystemIdGen,
            SystemClock.now(),
            &user,
            "fixture",
            "private",
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut cfg = ServerConfig::new(db.clone(), vec![7u8; 32], user.clone());
        cfg.initial_active_project = Some(project.clone());
        let (router, state) = build_app_with_state(cfg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            url: format!("http://127.0.0.1:{}", addr.port()),
            project,
            db,
            user,
            state,
            _dir: dir,
        }
    }

    /// A bearer token for the REST path, issued in this TempDir database only.
    pub fn token(&self) -> String {
        let scopes: Vec<String> = ["graph:read", "graph:contribute", "graph:context"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        cboard_storage::tokens::issue(
            &self.db,
            &SystemIdGen,
            SystemClock.now(),
            &self.user,
            &self.project,
            "test",
            &scopes,
            30,
        )
        .unwrap()["token"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn session_cookie(url: &str) -> String {
    let res = client()
        .get(format!("{url}/v1/session"))
        .send()
        .await
        .unwrap();
    let raw = res
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .expect("a cookie-less GET under /v1 starts the session")
        .to_str()
        .unwrap()
        .to_owned();
    raw.split(';').next().unwrap().to_owned()
}

async fn mcp(url: &str, name: &str, arguments: Value) -> Value {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
    let res = client()
        .post(format!("{url}/mcp"))
        .header("accept", "application/json, text/event-stream")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    res.json().await.unwrap()
}

async fn get(url: &str, cookie: &str) -> (u16, Value) {
    let res = client()
        .get(url)
        .header(reqwest::header::COOKIE, cookie)
        .send()
        .await
        .unwrap();
    let status = res.status().as_u16();
    (status, res.json().await.unwrap_or(Value::Null))
}

/// Tokenless MCP submit; panics unless applied. Returns the receipt data.
async fn submit(url: &str, contribution: &Contribution) -> Value {
    let reply = mcp(
        url,
        "submit_contribution",
        json!({"contribution": contribution}),
    )
    .await;
    let text = reply
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .unwrap();
    assert_ne!(
        reply.pointer("/result/isError"),
        Some(&json!(true)),
        "{text}"
    );
    let receipt: Value = serde_json::from_str(text).unwrap();
    assert_eq!(receipt["data"]["status"], "applied", "{text}");
    receipt["data"].clone()
}

/// Gate before any production change: tokenless MCP writes land, and every REST read route that
/// sync uses (query with cursor and since, edges with since, node edges) answers the session cookie
/// on a private project.
#[tokio::test]
async fn smoke_session_cookie_reads_every_sync_route() {
    let s = LocalServer::start().await;
    let mut a = node("a");
    a.node_type = "file".into();
    let contribution = Contribution {
        contribution_id: "smoke-1".into(),
        summary: "smoke".into(),
        nodes: vec![a, node("b"), node("c"), node("d"), node("e")],
        edges: vec![],
        revisions: vec![],
        edge_revisions: vec![],
    };
    let receipt = submit(&s.url, &contribution).await;
    let ids = receipt["nodeIds"].as_array().unwrap();
    let edge = Contribution {
        contribution_id: "smoke-2".into(),
        summary: "smoke edge".into(),
        nodes: vec![],
        edges: vec![EdgeInput {
            from: ids[0].as_str().unwrap().into(),
            to: ids[1].as_str().unwrap().into(),
            edge_type: "contains".into(),
            provenance: vec![location()],
            derivation: "extracted".into(),
            properties: [("contextNamespace".to_string(), json!("fixture"))]
                .into_iter()
                .collect(),
        }],
        revisions: vec![],
        edge_revisions: vec![],
    };
    submit(&s.url, &edge).await;

    let cookie = session_cookie(&s.url).await;
    let base = format!("{}/v1/graph/projects/{}", s.url, s.project);
    let (st, page) = get(&format!("{base}/query?namespace=fixture&limit=2"), &cookie).await;
    assert_eq!(st, 200, "{page}");
    assert_eq!(page["nodes"].as_array().unwrap().len(), 2);
    let cursor = page["nextCursor"].as_str().expect("a second page");
    let (st, page2) = get(
        &format!(
            "{base}/query?namespace=fixture&limit=2&cursor={}",
            form_urlencoded::byte_serialize(cursor.as_bytes()).collect::<String>()
        ),
        &cookie,
    )
    .await;
    assert_eq!(st, 200, "{page2}");
    let (st, since) = get(
        &format!("{base}/query?namespace=fixture&limit=300&include_inactive=true&since=0"),
        &cookie,
    )
    .await;
    assert_eq!(st, 200, "{since}");
    assert_eq!(since["nodes"].as_array().unwrap().len(), 5);
    let (st, edges) = get(
        &format!("{base}/edges?namespace=fixture&limit=300&include_inactive=true&since=0"),
        &cookie,
    )
    .await;
    assert_eq!(st, 200, "{edges}");
    assert_eq!(edges["edges"].as_array().unwrap().len(), 1);
    let id = since["nodes"][0]["id"].as_str().unwrap();
    let (st, one) = get(&format!("{base}/nodes/{id}?include_inactive=true"), &cookie).await;
    assert_eq!(st, 200, "{one}");
    // Without the cookie a private project is invisible.
    let (st, _) = get(&format!("{base}/query?namespace=fixture&limit=2"), "").await;
    assert_ne!(st, 200);
}

/// Nodes by client key, and edges as (type, from key, to key).
type Graph = (BTreeMap<String, Value>, Vec<(String, String, String)>);

fn local_api(s: &LocalServer) -> ContextApi {
    ContextApi::new(
        &s.url,
        &s.project,
        Token::new(""),
        ContextApiOptions {
            local: true,
            ..ContextApiOptions::default()
        },
    )
    .unwrap()
}

/// One file containing `n` symbols, bodies padded so batches are split near the size limit.
fn snapshot(n: usize, body: &str) -> Snapshot {
    let mut file = node("src/lib.rs");
    file.node_type = "file".into();
    let symbols: Vec<NodeInput> = (0..n)
        .map(|i| NodeInput {
            body: format!("{body} {i} {}", "x".repeat(600)),
            ..node(&format!("sym{i:04}"))
        })
        .collect();
    let edges = symbols
        .iter()
        .map(|s| EdgeInput {
            from: "src/lib.rs".into(),
            to: s.client_key.clone(),
            edge_type: "contains".into(),
            provenance: vec![location()],
            derivation: "extracted".into(),
            properties: Default::default(),
        })
        .collect();
    Snapshot {
        nodes: std::iter::once(file).chain(symbols).collect(),
        edges,
    }
}

async fn sync(api: &ContextApi, snapshot: &Snapshot) -> usize {
    reconcile(
        api,
        snapshot,
        "fixture",
        true,
        &HashMap::new(),
        &HashMap::new(),
    )
    .await
    .unwrap()
    .contributions
}

/// Every page of a cookie-authenticated REST read.
async fn pages(s: &LocalServer, route: &str, key: &str) -> Vec<Value> {
    let cookie = session_cookie(&s.url).await;
    let base = format!(
        "{}/v1/graph/projects/{}/{route}?namespace=fixture&limit=300",
        s.url, s.project
    );
    let (mut out, mut cursor) = (Vec::new(), None::<String>);
    loop {
        let url = match &cursor {
            Some(c) => format!(
                "{base}&cursor={}",
                form_urlencoded::byte_serialize(c.as_bytes()).collect::<String>()
            ),
            None => base.clone(),
        };
        let (status, page) = get(&url, &cookie).await;
        assert_eq!(status, 200, "{page}");
        out.extend(page[key].as_array().unwrap().iter().cloned());
        match page["nextCursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => return out,
        }
    }
}

/// The active graph by client key: what sync is meant to write, without ids, actors or revisions.
async fn graph(s: &LocalServer) -> Graph {
    let nodes = pages(s, "query", "nodes").await;
    let key_of: HashMap<String, String> = nodes
        .iter()
        .map(|n| {
            (
                n["id"].as_str().unwrap().to_owned(),
                n["clientKey"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let projected = nodes
        .iter()
        .map(|n| {
            (
                n["clientKey"].as_str().unwrap().to_owned(),
                json!({"type": n["type"], "title": n["title"], "body": n["body"], "provenance": n["provenance"]}),
            )
        })
        .collect();
    let mut edges: Vec<_> = pages(s, "edges", "edges")
        .await
        .iter()
        .map(|e| {
            let end = |k: &str| {
                key_of
                    .get(e[k].as_str().unwrap())
                    .cloned()
                    .unwrap_or_default()
            };
            (
                e["type"].as_str().unwrap().to_owned(),
                end("from"),
                end("to"),
            )
        })
        .collect();
    edges.sort();
    (projected, edges)
}

fn expected(snapshot: &Snapshot) -> Graph {
    let nodes = snapshot
        .nodes
        .iter()
        .map(|n| {
            (
                n.client_key.clone(),
                json!({"type": n.node_type, "title": n.title, "body": n.body, "provenance": serde_json::to_value(&n.provenance).unwrap()}),
            )
        })
        .collect();
    let mut edges: Vec<_> = snapshot
        .edges
        .iter()
        .map(|e| (e.edge_type.clone(), e.from.clone(), e.to.clone()))
        .collect();
    edges.sort();
    (nodes, edges)
}

/// Local sync end to end on a real server: the graph matches the snapshot after a first run, after a
/// run that changes and drops nodes (since + supersede), and an unchanged third run writes nothing.
#[tokio::test]
async fn local_sync_writes_the_snapshot_through_tokenless_mcp() {
    let s = LocalServer::start().await;
    let api = local_api(&s);
    let first = snapshot(320, "v1");
    assert!(
        sync(&api, &first).await >= 2,
        "320 padded nodes need several batches"
    );
    assert_eq!(graph(&s).await, expected(&first));

    let mut second = snapshot(310, "v1");
    second.nodes[5].body = "changed".into();
    assert!(sync(&api, &second).await >= 1);
    assert_eq!(graph(&s).await, expected(&second));

    // A fresh client (cold head cache) over the same graph: nothing to write.
    assert_eq!(sync(&local_api(&s), &second).await, 0);
}

/// The open project is the write target: a client configured for another project writes nothing.
#[tokio::test]
async fn local_sync_refuses_a_project_that_is_not_open() {
    let s = LocalServer::start().await;
    let api = ContextApi::new(
        &s.url,
        "019a4000-0000-7000-8000-0000000000ff",
        Token::new(""),
        ContextApiOptions {
            local: true,
            ..ContextApiOptions::default()
        },
    )
    .unwrap();
    let error = reconcile(
        &api,
        &snapshot(3, "v1"),
        "fixture",
        true,
        &HashMap::new(),
        &HashMap::new(),
    )
    .await
    .unwrap_err()
    .to_string();
    // Reads of a project that is not visible fail first, or the whoami guard stops the write.
    assert!(!error.is_empty());
    assert!(pages(&s, "query", "nodes").await.is_empty());
}

/// The hosted write path against a TempDir server: a hosted-mode client (bearer token, project_id)
/// talks to this proxy, which turns MCP `submit_contribution` into the token-only REST
/// `POST .../contributions` (the local server's /mcp is always the tokenless local agent) and
/// forwards REST reads with the token.
async fn rest_proxy(s: &LocalServer) -> String {
    use axum::{body::Body, extract::Request, response::Response, Router};
    let upstream = s.url.clone();
    let project = s.project.clone();
    let app = Router::new().fallback(move |request: Request| {
        let (upstream, project) = (upstream.clone(), project.clone());
        async move {
            let (parts, body) = request.into_parts();
            let auth = parts.headers.get("authorization").unwrap().to_str().unwrap().to_owned();
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let reply = if parts.uri.path() == "/mcp" {
                let call: Value = serde_json::from_slice(&bytes).unwrap();
                let tool = call["params"]["name"].as_str().unwrap();
                let args = &call["params"]["arguments"];
                assert_eq!(args["project_id"], json!(project), "hosted calls name the project");
                let data = match tool {
                    "submit_contribution" => {
                        use base64::Engine;
                        let raw = base64::engine::general_purpose::STANDARD
                            .decode(args["contribution_b64"].as_str().unwrap())
                            .unwrap();
                        let res = client()
                            .post(format!("{upstream}/v1/graph/projects/{project}/contributions"))
                            .header("authorization", &auth)
                            .header("content-type", "application/json")
                            .body(raw)
                            .send()
                            .await
                            .unwrap();
                        assert!(res.status().is_success(), "REST contribution: {}", res.status());
                        res.json::<Value>().await.unwrap()
                    }
                    other => panic!("unexpected hosted tool {other}"),
                };
                let text = json!({"untrusted": true, "data": data}).to_string();
                json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": text}]}})
                    .to_string()
            } else {
                let res = client()
                    .get(format!("{upstream}{}", parts.uri))
                    .header("authorization", &auth)
                    .send()
                    .await
                    .unwrap();
                assert!(res.status().is_success(), "REST read {}: {}", parts.uri, res.status());
                res.text().await.unwrap()
            };
            Response::builder()
                .header("content-type", "application/json")
                .body(Body::from(reply))
                .unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

fn hosted_api(s: &LocalServer, proxy: &str) -> ContextApi {
    ContextApi::new(
        proxy,
        &s.project,
        Token::new(s.token()),
        ContextApiOptions::default(),
    )
    .unwrap()
}

/// No client key appears twice among active nodes.
async fn unique_keys(s: &LocalServer) {
    let nodes = pages(s, "query", "nodes").await;
    let (graph, _) = graph(s).await;
    assert_eq!(nodes.len(), graph.len(), "duplicate clientKeys");
}

/// Same snapshots, two TempDir servers: REST with a token on one, tokenless MCP on the other. The
/// graphs match each other and the snapshot after each run; an unchanged run writes nothing.
#[tokio::test]
async fn rest_with_a_token_and_tokenless_mcp_build_the_same_graph() {
    let (rest, mcp) = (LocalServer::start().await, LocalServer::start().await);
    let proxy = rest_proxy(&rest).await;
    let (via_rest, via_mcp) = (hosted_api(&rest, &proxy), local_api(&mcp));
    let first = snapshot(320, "v1");
    let mut second = snapshot(310, "v1");
    second.nodes[5].body = "changed".into();
    for snap in [&first, &second] {
        assert!(sync(&via_rest, snap).await >= 1);
        assert!(sync(&via_mcp, snap).await >= 1);
        let (a, b) = (graph(&rest).await, graph(&mcp).await);
        assert_eq!(a, b);
        assert_eq!(a, expected(snap));
    }
    assert_eq!(sync(&hosted_api(&rest, &proxy), &second).await, 0);
    assert_eq!(sync(&local_api(&mcp), &second).await, 0);
    unique_keys(&rest).await;
    unique_keys(&mcp).await;
}

/// The live case: a graph written through REST by a token is re-synced by the local agent over MCP.
/// Changes and drops apply, nothing is duplicated, and a further unchanged run writes nothing.
#[tokio::test]
async fn a_rest_seeded_graph_resyncs_over_local_mcp() {
    let s = LocalServer::start().await;
    let proxy = rest_proxy(&s).await;
    assert!(sync(&hosted_api(&s, &proxy), &snapshot(320, "v1")).await >= 1);
    let mut changed = snapshot(300, "v1");
    changed.nodes[1].body = "rewritten".into();
    changed.nodes[2].title = "renamed".into();
    assert!(sync(&local_api(&s), &changed).await >= 1);
    assert_eq!(graph(&s).await, expected(&changed));
    unique_keys(&s).await;
    assert_eq!(sync(&local_api(&s), &changed).await, 0);
}

/// Large bodies push a batch near the 200000-byte contribution limit: it lands whole or halved.
#[tokio::test]
async fn a_near_limit_batch_lands_through_real_mcp() {
    let s = LocalServer::start().await;
    let mut big = snapshot(50, "v1");
    for n in big.nodes.iter_mut().skip(1) {
        n.body = format!("{} {}", n.client_key, "y".repeat(3_600));
    }
    assert!(sync(&local_api(&s), &big).await >= 1);
    assert_eq!(graph(&s).await, expected(&big));
}

// ---- project binding (X-Cboard-Project) and the tokenless local brief, against the real server

impl LocalServer {
    /// A second project in the same database.
    fn other_project(&self, title: &str) -> String {
        cboard_storage::projects::create(
            &self.db,
            &SystemIdGen,
            SystemClock.now(),
            &self.user,
            title,
            "private",
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// What the cboard window has open.
    fn open(&self, project: &str) {
        *self.state.active_project_id.write().unwrap() = Some(project.to_owned());
    }

    fn nodes_in(&self, project: &str) -> i64 {
        self.db
            .writer()
            .query_row(
                "SELECT count(*) FROM graph_nodes WHERE project_id = ?1",
                [project],
                |r| r.get(0),
            )
            .unwrap()
    }
}

#[tokio::test]
async fn a_bound_local_sync_lands_in_its_project_while_the_window_shows_another() {
    let s = LocalServer::start().await;
    let other = s.other_project("other");
    s.open(&other);
    let api = local_api(&s);
    assert!(sync(&api, &snapshot(3, "v1")).await > 0);
    assert!(s.nodes_in(&s.project) > 0);
    assert_eq!(s.nodes_in(&other), 0);
}

#[tokio::test]
async fn a_bound_write_to_a_missing_project_stops_before_writing() {
    let s = LocalServer::start().await;
    let missing = "019a4000-0000-7000-8000-0000000000ff";
    let api = ContextApi::new(
        &s.url,
        missing,
        Token::new(""),
        ContextApiOptions {
            local: true,
            ..ContextApiOptions::default()
        },
    )
    .unwrap();
    let error = api
        .submit(&Contribution {
            contribution_id: "missing".into(),
            summary: "s".into(),
            nodes: vec![node("k1")],
            ..Contribution::default()
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("is not on the local server") && error.contains(missing),
        "{error}"
    );
    assert_eq!(s.nodes_in(&s.project), 0);
}

async fn local_brief(s: &LocalServer, project: &str) -> String {
    let dir = cboard_testdir::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".cboard.json"),
        json!({"server": s.url, "projectId": project}).to_string(),
    )
    .unwrap();
    let env = |_: &str| None;
    cboard_context::kit::brief::brief_for_root(cboard_context::kit::brief::BriefForRoot::new(
        dir.path(),
        &env,
    ))
    .await
}

#[tokio::test]
async fn a_tokenless_local_brief_is_fresh_for_the_bound_project() {
    let s = LocalServer::start().await;
    let brief = local_brief(&s, &s.project).await;
    assert!(brief.contains("project \"fixture\""), "{brief}");
    assert!(
        !brief.contains("stale") && !brief.contains("unavailable"),
        "{brief}"
    );
    let hook = cboard_context::kit::brief::hook_output(&brief);
    assert!(!hook.contains("systemMessage"), "{hook}");

    // An uppercase projectId and another project open in the window change nothing.
    let other = s.other_project("other");
    s.open(&other);
    let brief = local_brief(&s, &s.project.to_ascii_uppercase()).await;
    assert!(brief.contains("project \"fixture\""), "{brief}");
    assert!(
        !brief.contains("stale") && !brief.contains("unavailable"),
        "{brief}"
    );
}

#[tokio::test]
async fn a_local_brief_for_a_missing_project_says_so() {
    let s = LocalServer::start().await;
    let missing = "019a4000-0000-7000-8000-0000000000ff";
    let brief = local_brief(&s, missing).await;
    assert!(
        brief.starts_with("cboard graph brief unavailable"),
        "{brief}"
    );
    assert!(
        brief.contains("is not on the local server") && brief.contains(missing),
        "{brief}"
    );
    let hook = cboard_context::kit::brief::hook_output(&brief);
    assert!(hook.contains("systemMessage"), "{hook}");
}

#[tokio::test]
async fn a_local_goal_lands_in_the_bound_project_while_the_window_shows_another() {
    use cboard_context::kit::connect::{set_goal, ConnectDeps, GoalAction};
    let s = LocalServer::start().await;
    let other = s.other_project("other");
    s.open(&other);
    let dir = cboard_testdir::tempdir().unwrap();
    let bind = |project: &str, goal: Option<&str>| {
        let mut config = json!({"server": s.url, "projectId": project});
        if let Some(id) = goal {
            config["goalNodeId"] = json!(id);
        }
        std::fs::write(dir.path().join(".cboard.json"), config.to_string()).unwrap();
    };
    let mut deps = ConnectDeps::process();
    deps.env = Arc::new(|_| None);

    bind(&s.project, None);
    let (action, id) = set_goal(dir.path(), "Ship it", &deps).await.unwrap();
    assert_eq!(action, GoalAction::Created);
    assert_eq!((s.nodes_in(&s.project), s.nodes_in(&other)), (1, 0));
    let (action, same) = set_goal(dir.path(), "Ship it", &deps).await.unwrap();
    assert_eq!((action, &same), (GoalAction::Unchanged, &id));

    // A goalNodeId that is not in the bound project (written by the old bug) is replaced.
    bind(&other, Some(&id));
    let (action, fresh) = set_goal(dir.path(), "Ship it", &deps).await.unwrap();
    assert_eq!(action, GoalAction::Created);
    assert_ne!(fresh, id);
    assert_eq!((s.nodes_in(&s.project), s.nodes_in(&other)), (1, 1));
}

/// `graph_pack` and `impacted_tests` over what a real code sync writes, not hand-seeded nodes.
#[tokio::test]
async fn pack_and_impacted_tests_read_a_synced_repository() {
    let s = LocalServer::start().await;
    let dir = cboard_testdir::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/a.ts"),
        "export function add() { return 1; }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/a.test.ts"),
        "import { add } from './a';\nadd();\n",
    )
    .unwrap();
    std::fs::write(
        root.join(".cboard.json"),
        json!({"server": s.url, "projectId": s.project}).to_string(),
    )
    .unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "src"],
        &["commit", "-q", "-m", "c"],
    ] {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath=none"])
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(ok.success(), "{args:?}");
    }
    let env = |_: &str| None;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    cboard_context::cli::sync(&[], root, &env, &mut out, &mut err)
        .await
        .unwrap();

    for target in ["src/a.ts", "src/a.ts#add"] {
        let args = cboard_context::kit::pack::parse_pack_args(&[
            target.to_owned(),
            "--format=json".to_owned(),
        ])
        .unwrap();
        let text = cboard_context::kit::pack::pack_in(root, &env, &args)
            .await
            .unwrap();
        let pack: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(pack["nodes"][0]["path"], "src/a.ts", "{text}");
        assert!(text.contains("src/a.test.ts"), "{text}");
    }

    for args in [
        json!({"paths": ["src/a.ts"]}),
        json!({"symbols": ["src/a.ts#add"]}),
        json!({"symbols": ["add"]}),
    ] {
        let reply = mcp(&s.url, "impacted_tests", args).await;
        let text = reply
            .pointer("/result/content/0/text")
            .and_then(Value::as_str)
            .unwrap();
        let data: Value = serde_json::from_str(text).unwrap();
        assert_eq!(data["data"]["tests"][0]["path"], "src/a.test.ts", "{text}");
        assert_eq!(data["data"]["unmapped"], json!([]), "{text}");
    }
}
