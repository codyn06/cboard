//! ContextApi over HTTP against a local axum mock (never a real server).
mod api_support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api_support::*;
use cboard_context::api::{submit_batch, ApiError, ContextApi, ContextApiOptions, Token};
use cboard_context::cache::HeadStore;
use cboard_context::model::{Contribution, NodeInput};
use cboard_context::wake::WakeOptions;
use serde_json::{json, Value};

fn envelope(nodes: &[NodeInput]) -> Contribution {
    Contribution {
        contribution_id: "c1".into(),
        summary: "s".into(),
        nodes: nodes.to_vec(),
        ..Contribution::default()
    }
}
fn body() -> Contribution {
    envelope(&[])
}
fn receipt() -> Value {
    json!({"status": "applied", "conflicts": [], "nodeIds": ["n1"], "edgeIds": [], "graphRevision": 2})
}

#[tokio::test]
async fn submit_goes_through_the_mcp_tool_and_unwraps_the_receipt() {
    let mock = serve(|_| mcp_data(receipt())).await;
    let got = api(&mock).submit(&body()).await.unwrap();
    assert_eq!(got.node_ids, ["n1"]);
    let seen = mock.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!((seen[0].method.as_str(), seen[0].path()), ("POST", "/mcp"));
    assert_eq!(seen[0].headers["authorization"], format!("Bearer {TOKEN}"));
    assert!(seen[0].headers["accept"].contains("application/json"));
    let sent = seen[0].json();
    assert_eq!(
        (sent["jsonrpc"].as_str(), sent["method"].as_str()),
        (Some("2.0"), Some("tools/call"))
    );
    assert_eq!(sent["params"]["name"], "submit_contribution");
    let mut keys: Vec<_> = sent["params"]["arguments"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    keys.sort();
    assert_eq!(keys, ["contribution_b64", "project_id"]);
    assert_eq!(sent["params"]["arguments"]["project_id"], PROJECT);
    assert_eq!(
        seen[0].contribution(),
        serde_json::to_value(body()).unwrap()
    );
}

#[tokio::test]
async fn tool_errors_returned_contributions_and_http_failures() {
    let mock = serve(|_| mcp_tool_error("FORBIDDEN")).await;
    assert_eq!(
        api(&mock).submit(&body()).await.unwrap_err().to_string(),
        "Graph MCP submit_contribution: FORBIDDEN"
    );
    let mock = serve(|_| {
        mcp_data(json!({"status": "returned", "conflicts": [{"code": "X"}], "nodeIds": []}))
    })
    .await;
    let error = api(&mock).submit(&body()).await.unwrap_err().to_string();
    assert_eq!(
        error,
        r#"Contribution returned; batch applied nothing: [{"code":"X"}]"#
    );
    let mock = serve(|_| Resp::status(403)).await;
    assert_eq!(
        api(&mock).submit(&body()).await.unwrap_err(),
        ApiError::Http(403)
    );
    let mock = serve(|_| {
        Resp::json(
            200,
            json!({"jsonrpc": "2.0", "id": 1, "error": {"message": "bad"}}),
        )
    })
    .await;
    assert_eq!(
        api(&mock).submit(&body()).await.unwrap_err().to_string(),
        "Graph MCP submit_contribution: bad"
    );
    let mock = serve(|_| mcp_data(Value::Null)).await;
    // data: null is present, so it is not a truncated reply (it just is not a receipt)
    assert!(api(&mock).submit(&body()).await.is_err());
    let mock = serve(|_| {
        Resp::json(
            200,
            json!({"result": {"content": [{"text": "{\"truncated\":true,\"data\":{}}"}]}}),
        )
    })
    .await;
    assert_eq!(
        api(&mock).submit(&body()).await.unwrap_err().to_string(),
        "Graph MCP submit_contribution: response truncated"
    );
}

#[tokio::test]
async fn contribution_recorded_maps_not_found_to_false() {
    let mock = serve(|_| mcp_tool_error("NOT_FOUND")).await;
    assert!(!api(&mock).contribution_recorded("c1").await.unwrap());
    assert_eq!(
        mock.seen()[0].json()["params"]["arguments"],
        json!({"project_id": PROJECT, "contribution_id": "c1"})
    );
    let mock = serve(|_| mcp_data(receipt())).await;
    assert!(api(&mock).contribution_recorded("c1").await.unwrap());
    let mock = serve(|_| mcp_tool_error("FORBIDDEN")).await;
    assert!(api(&mock)
        .contribution_recorded("c1")
        .await
        .unwrap_err()
        .to_string()
        .contains("FORBIDDEN"));
}

fn five_nodes() -> Vec<NodeInput> {
    (0..5).map(|i| node(&format!("k{i}"))).collect()
}
fn applied_for(req: &Req) -> Resp {
    applied(&req.contribution())
}

#[tokio::test]
async fn a_5xx_not_recorded_is_retried_once_as_two_halves() {
    let submits = Arc::new(AtomicUsize::new(0));
    let counter = submits.clone();
    let mock = serve(move |req| match req.tool().as_deref() {
        Some("submit_contribution") if counter.fetch_add(1, Ordering::SeqCst) == 0 => {
            Resp::status(500)
        }
        Some("submit_contribution") => applied_for(req),
        Some("get_contribution_status") => mcp_tool_error("NOT_FOUND"),
        other => panic!("unexpected {other:?}"),
    })
    .await;
    let out = submit_batch(&api(&mock), &five_nodes(), envelope)
        .await
        .unwrap();
    let sizes: Vec<usize> = out.iter().map(|(items, _)| items.len()).collect();
    assert_eq!(sizes, [3, 2]);
    let submitted: Vec<usize> = mock
        .tool_calls("submit_contribution")
        .iter()
        .map(|r| r.contribution()["nodes"].as_array().unwrap().len())
        .collect();
    assert_eq!(submitted, [5, 3, 2]);
    let status = &mock.tool_calls("get_contribution_status")[0];
    assert_eq!(
        status.json()["params"]["arguments"]["contribution_id"],
        mock.tool_calls("submit_contribution")[0].contribution()["contributionId"]
    );
}

#[tokio::test]
async fn a_5xx_already_recorded_is_an_error_without_halves() {
    let mock = serve(|req| match req.tool().as_deref() {
        Some("submit_contribution") => Resp::status(502),
        _ => mcp_data(receipt()),
    })
    .await;
    let error = submit_batch(&api(&mock), &five_nodes(), envelope)
        .await
        .unwrap_err();
    assert_eq!(error, ApiError::Http(502));
    assert_eq!(mock.tool_calls("submit_contribution").len(), 1);
}

#[tokio::test]
async fn a_batch_of_one_is_never_halved_and_a_4xx_is_never_retried() {
    let mock = serve(|_| Resp::status(500)).await;
    let one = [node("only")];
    assert_eq!(
        submit_batch(&api(&mock), &one, envelope).await.unwrap_err(),
        ApiError::Http(500)
    );
    assert_eq!(mock.seen().len(), 1);
    let mock = serve(|_| Resp::status(403)).await;
    assert_eq!(
        submit_batch(&api(&mock), &five_nodes(), envelope)
            .await
            .unwrap_err(),
        ApiError::Http(403)
    );
    assert_eq!(mock.seen().len(), 1);
}

#[tokio::test]
async fn a_failing_half_stops_the_run() {
    let submits = Arc::new(AtomicUsize::new(0));
    let counter = submits.clone();
    let mock = serve(move |req| match req.tool().as_deref() {
        Some("submit_contribution") if counter.fetch_add(1, Ordering::SeqCst) < 2 => {
            Resp::status(500)
        }
        Some("submit_contribution") => applied_for(req),
        _ => mcp_tool_error("NOT_FOUND"),
    })
    .await;
    assert_eq!(
        submit_batch(&api(&mock), &five_nodes(), envelope)
            .await
            .unwrap_err(),
        ApiError::Http(500)
    );
    assert_eq!(mock.tool_calls("submit_contribution").len(), 2);
}

#[tokio::test]
async fn a_redirect_is_an_error_and_authorization_never_reaches_its_target() {
    let target = serve(|_| mcp_data(receipt())).await;
    let location = format!("{}/mcp", target.url);
    let mock = serve(move |_| Resp::status(302).header("location", &location)).await;
    assert_eq!(
        api(&mock).submit(&body()).await.unwrap_err(),
        ApiError::Http(302)
    );
    assert!(
        target.seen().is_empty(),
        "the redirect target was contacted"
    );
    assert_eq!(mock.seen().len(), 1);
    let get_error = api(&mock).all(&[("namespace", "ns")]).await.unwrap_err();
    assert_eq!(get_error, ApiError::Http(302));
    assert!(target.seen().is_empty());
}

#[tokio::test]
async fn a_request_that_takes_too_long_times_out() {
    let mock = serve(|_| mcp_data(receipt()).delayed(Duration::from_secs(60))).await;
    let options = ContextApiOptions {
        wake: WakeOptions {
            attempt_ms: Some(200),
            ..WakeOptions::default()
        },
        ..ContextApiOptions::default()
    };
    let started = Instant::now();
    let error = api_with(&mock, options).submit(&body()).await.unwrap_err();
    assert!(matches!(error, ApiError::Transport(_)), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[tokio::test]
async fn a_waking_service_is_retried_within_the_budget() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mock = serve(move |_| {
        if counter.fetch_add(1, Ordering::SeqCst) < 2 {
            Resp::status(503)
        } else {
            mcp_data(receipt())
        }
    })
    .await;
    let woke = Arc::new(Mutex::new(Vec::new()));
    let log = woke.clone();
    let options = ContextApiOptions {
        wake: WakeOptions {
            budget_ms: Some(60_000),
            on_wake: Some(Arc::new(move |m| log.lock().unwrap().push(m.to_string()))),
            sleep: Some(Arc::new(|_| Box::pin(async {}))),
            ..WakeOptions::default()
        },
        ..ContextApiOptions::default()
    };
    api_with(&mock, options).submit(&body()).await.unwrap();
    assert_eq!(mock.seen().len(), 3);
    assert_eq!(
        *woke.lock().unwrap(),
        ["hosted service is waking up (up to a minute)"]
    );
    // a local server has budget 0: one 503 is final
    let mock = serve(|_| Resp::status(503)).await;
    assert_eq!(
        api(&mock).submit(&body()).await.unwrap_err(),
        ApiError::Http(503)
    );
    assert_eq!(mock.seen().len(), 1);
}

#[tokio::test]
async fn the_token_never_appears_in_errors_or_debug_output() {
    let echo = |req: &Req| {
        Resp::json(
            500,
            json!({"echo": req.headers.get("authorization"), "body": req.body}),
        )
    };
    let mock = serve(echo).await;
    let client = api(&mock);
    let mut shown = vec![format!("{client:?}"), format!("{:?}", Token::new(TOKEN))];
    for error in [
        client.submit(&body()).await.unwrap_err(),
        client.all(&[("namespace", "ns")]).await.unwrap_err(),
        client.contribution_recorded("c").await.unwrap_err(),
    ] {
        shown.push(format!("{error} | {error:?}"));
    }
    let dead = ContextApi::new(
        "http://127.0.0.1:1",
        PROJECT,
        Token::new(TOKEN),
        ContextApiOptions::default(),
    )
    .unwrap();
    let error = dead.submit(&body()).await.unwrap_err();
    assert!(matches!(error, ApiError::Transport(_)));
    shown.push(format!("{error} | {error:?}"));
    for text in shown {
        assert!(!text.contains(TOKEN), "{text}");
    }
}

fn page(nodes: usize, cursor: Option<&str>, truncated: bool, revision: i64) -> Value {
    let mut v = json!({"nodes": (0..nodes).map(|_| Value::Null).filter(|_: &Value| false).collect::<Vec<Value>>(), "edges": [], "revision": revision, "truncated": truncated});
    if let Some(c) = cursor {
        v["nextCursor"] = json!(c);
    }
    v
}

#[tokio::test]
async fn paging_follows_cursors_and_reports_the_oldest_revision() {
    let mock = serve(|req| {
        let q = req.query();
        if req.path().ends_with("/edges") {
            return match q.get("cursor") {
                None => Resp::json(
                    200,
                    json!({"edges": [], "truncated": true, "nextCursor": "e1", "revision": 9}),
                ),
                Some(_) => Resp::json(200, json!({"edges": [], "truncated": false, "revision": 7})),
            };
        }
        match q.get("cursor").map(String::as_str) {
            None => Resp::json(200, page(0, Some("c1"), true, 9)),
            Some("c1") => Resp::json(200, page(0, Some("c2"), true, 8)),
            _ => Resp::json(200, page(0, None, false, 7)),
        }
    })
    .await;
    let client = api(&mock);
    let all = client.all(&[("namespace", "ns")]).await.unwrap();
    assert_eq!(
        (all.revision, all.truncated, all.next_cursor),
        (7, false, None)
    );
    let (edges, revision) = client.all_edges("ns", None).await.unwrap();
    assert_eq!((edges.len(), revision), (0, 7));
    let urls: Vec<String> = mock.seen().iter().map(|r| r.uri.clone()).collect();
    assert_eq!(
        urls[0],
        format!("/v1/graph/projects/{PROJECT}/query?namespace=ns&limit=300")
    );
    assert!(
        urls[1].ends_with("&cursor=c1") && urls[2].ends_with("&cursor=c2"),
        "{urls:?}"
    );
    assert!(urls
        .iter()
        .any(|u| u.contains("/edges?") && !u.contains("include_inactive")));
    assert!(mock
        .seen()
        .iter()
        .all(|r| r.headers["authorization"] == format!("Bearer {TOKEN}")));
}

#[tokio::test]
async fn paging_refuses_repeated_cursors_and_truncation_without_continuation() {
    let mock = serve(|req| {
        if req.path().ends_with("/edges") {
            Resp::json(
                200,
                json!({"edges": [], "truncated": true, "nextCursor": "same", "revision": 1}),
            )
        } else {
            Resp::json(200, page(0, Some("same"), true, 1))
        }
    })
    .await;
    let client = api(&mock);
    assert_eq!(
        client.all(&[]).await.unwrap_err().to_string(),
        "Repeated graph cursor"
    );
    assert_eq!(
        client.all_edges("ns", None).await.unwrap_err().to_string(),
        "Repeated edge cursor"
    );
    let mock = serve(|req| {
        if req.path().contains("/nodes/") {
            Resp::json(200, json!({"edges": [], "truncated": true}))
        } else if req.path().ends_with("/edges") {
            Resp::json(200, json!({"edges": [], "truncated": true, "revision": 1}))
        } else {
            Resp::json(200, page(0, None, true, 1))
        }
    })
    .await;
    let client = api(&mock);
    assert_eq!(
        client.all(&[]).await.unwrap_err().to_string(),
        "Graph response truncated without continuation"
    );
    assert_eq!(
        client.all_edges("ns", None).await.unwrap_err().to_string(),
        "Edge list truncated without continuation"
    );
    assert_eq!(
        client.node_edges("n1").await.unwrap_err().to_string(),
        "Node edges truncated without continuation"
    );
}

#[tokio::test]
async fn node_edges_pages_by_edge_cursor() {
    let mock = serve(|req| match req.query().get("edge_cursor") {
        None => Resp::json(
            200,
            json!({"edges": [], "truncated": true, "nextEdgeCursor": "a b"}),
        ),
        Some(c) => {
            assert_eq!(c, "a b");
            Resp::json(200, json!({"edges": [], "truncated": false}))
        }
    })
    .await;
    assert!(api(&mock).node_edges("n1").await.unwrap().is_empty());
    let seen = mock.seen();
    assert_eq!(
        seen[0].uri,
        format!("/v1/graph/projects/{PROJECT}/nodes/n1?include_inactive=true")
    );
    assert_eq!(seen.len(), 2);
}

#[tokio::test]
async fn all_edges_sends_since_only_for_a_delta_read() {
    let mock =
        serve(|_| Resp::json(200, json!({"edges": [], "truncated": false, "revision": 4}))).await;
    api(&mock).all_edges("ns", Some(3)).await.unwrap();
    let uri = mock.seen()[0].uri.clone();
    assert!(
        uri.contains("include_inactive=true") && uri.contains("since=3"),
        "{uri}"
    );
}

#[derive(Default)]
struct Memory(Mutex<Vec<(String, String)>>);
impl HeadStore for Memory {
    fn get(&self, key: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }
    fn set(&self, key: &str, value: &str) -> std::io::Result<()> {
        let mut data = self.0.lock().unwrap();
        data.retain(|(k, _)| k != key);
        data.push((key.into(), value.into()));
        Ok(())
    }
}

#[tokio::test]
async fn heads_read_the_delta_since_the_cached_revision() {
    let mock = serve(|req| {
        if req.path().ends_with("/edges") {
            Resp::json(200, json!({"edges": [], "truncated": false, "revision": 4}))
        } else {
            Resp::json(
                200,
                json!({"nodes": [], "edges": [], "truncated": false, "revision": 4}),
            )
        }
    })
    .await;
    let store = Arc::new(Memory::default());
    let client = api_with(
        &mock,
        ContextApiOptions {
            heads: Some(store.clone()),
            ..ContextApiOptions::default()
        },
    );
    client.node_heads("ns").await.unwrap();
    client.edge_heads("ns", false).await.unwrap();
    assert!(mock.seen().iter().all(|r| !r.uri.contains("since=")));
    client.node_heads("ns").await.unwrap();
    client.edge_heads("ns", false).await.unwrap();
    let urls: Vec<String> = mock.seen().iter().map(|r| r.uri.clone()).collect();
    assert_eq!(urls.len(), 4);
    assert!(
        urls[2].contains("since=4") && urls[2].contains("include_inactive=true"),
        "{urls:?}"
    );
    assert!(urls[3].contains("since=4"));
    assert_eq!(store.0.lock().unwrap().len(), 2);
    // a fresh edge read ignores the cached revision
    client.edge_heads("ns", true).await.unwrap();
    assert!(!mock.seen().last().unwrap().uri.contains("since="));
}

#[test]
fn constructor_guards() {
    let make = |server: &str, project: &str| {
        ContextApi::new(
            server,
            project,
            Token::new("t"),
            ContextApiOptions::default(),
        )
        .map(|_| ())
    };
    assert_eq!(make("https://graph.example/", PROJECT), Ok(()));
    assert_eq!(
        make("http://graph.example", PROJECT)
            .unwrap_err()
            .to_string(),
        "Remote servers require HTTPS"
    );
    assert_eq!(
        make("https://u:p@graph.example", PROJECT)
            .unwrap_err()
            .to_string(),
        "Invalid server URL"
    );
    assert_eq!(
        make("https://graph.example", "nope")
            .unwrap_err()
            .to_string(),
        "Project must be a UUID"
    );
}
