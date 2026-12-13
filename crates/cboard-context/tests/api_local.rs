//! ContextApi against a local server (desktop app or `cboard serve`): tokenless MCP writes, a
//! session cookie for reads, a project check before every write. Local axum mocks only.
mod api_support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use api_support::*;
use cboard_context::api::{
    submit_batch, ApiError, ContextApi, ContextApiOptions, Token, LOCAL_AUTH_REQUIRED,
};
use cboard_context::model::{Contribution, NodeInput};
use serde_json::{json, Value};

fn local(mock: &Mock) -> ContextApi {
    ContextApi::new(
        &mock.url,
        PROJECT,
        Token::new(""),
        ContextApiOptions {
            local: true,
            ..ContextApiOptions::default()
        },
    )
    .unwrap()
}
fn envelope(nodes: &[NodeInput]) -> Contribution {
    Contribution {
        contribution_id: "c1".into(),
        summary: "s".into(),
        nodes: nodes.to_vec(),
        ..Contribution::default()
    }
}
fn five_nodes() -> Vec<NodeInput> {
    (0..5).map(|i| node(&format!("k{i}"))).collect()
}
fn receipt() -> Value {
    json!({"status": "applied", "conflicts": [], "nodeIds": ["n1"], "edgeIds": [], "graphRevision": 2})
}
fn me(project: &str) -> Resp {
    mcp_data(json!({"project": {"id": project, "title": "p"}}))
}
fn session() -> Resp {
    Resp::json(200, json!({})).header("set-cookie", LOCAL_COOKIE_HEADER)
}
fn truncated() -> Resp {
    Resp::json(
        200,
        json!({"result": {"content": [{"text": "{\"truncated\":true,\"data\":{}}"}]}}),
    )
}
fn rows() -> Resp {
    Resp::json(
        200,
        json!({"nodes": [], "edges": [], "truncated": false, "revision": 1}),
    )
}

#[tokio::test]
async fn writes_are_tokenless_without_project_id_and_checked_by_whoami_first() {
    let mock = serve_raw(|req| match req.tool().as_deref() {
        Some("whoami") => me(&PROJECT.to_uppercase()),
        _ => mcp_data(receipt()),
    })
    .await;
    let got = local(&mock).submit(&envelope(&[])).await.unwrap();
    assert_eq!(got.node_ids, ["n1"]);
    let seen = mock.seen();
    let tools: Vec<_> = seen.iter().map(|r| r.tool().unwrap()).collect();
    assert_eq!(tools, ["whoami", "submit_contribution"]);
    assert!(seen
        .iter()
        .all(|r| !r.headers.contains_key("authorization")));
    let args = seen[1].json()["params"]["arguments"].clone();
    assert_eq!(
        args.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["contribution_b64"]
    );
}

#[tokio::test]
async fn reads_carry_the_session_cookie_minted_once() {
    let mock = serve_raw(|req| match req.path() {
        "/v1/session" => session(),
        _ => rows(),
    })
    .await;
    let api = local(&mock);
    api.all(&[("namespace", "x")]).await.unwrap();
    api.all(&[("namespace", "y")]).await.unwrap();
    let seen = mock.seen();
    assert_eq!(seen.iter().filter(|r| r.path() == "/v1/session").count(), 1);
    let reads: Vec<_> = seen
        .iter()
        .filter(|r| r.path().contains("/v1/graph/"))
        .collect();
    assert_eq!(reads.len(), 2);
    for r in reads {
        assert_eq!(r.headers["cookie"], LOCAL_COOKIE);
        assert!(!r.headers.contains_key("authorization"));
    }
}

#[tokio::test]
async fn a_rejected_cookie_is_minted_again_once_then_the_read_fails_clearly() {
    // The second read's first attempt is rejected: a fresh cookie makes it succeed.
    let reads = Arc::new(AtomicUsize::new(0));
    let n = reads.clone();
    let mock = serve_raw(move |req| match req.path() {
        "/v1/session" => session(),
        _ if n.fetch_add(1, Ordering::SeqCst) == 1 => Resp::status(401),
        _ => rows(),
    })
    .await;
    let api = local(&mock);
    api.all(&[]).await.unwrap();
    api.all(&[]).await.unwrap();
    assert_eq!(
        mock.seen()
            .iter()
            .filter(|r| r.path() == "/v1/session")
            .count(),
        2
    );

    // Always rejected: one re-mint, then the local-auth message.
    let mock = serve_raw(|req| match req.path() {
        "/v1/session" => session(),
        _ => Resp::status(401),
    })
    .await;
    let error = local(&mock).all(&[]).await.unwrap_err();
    assert_eq!(error.to_string(), LOCAL_AUTH_REQUIRED);
    assert_eq!(mock.seen().len(), 4);

    // No cookie offered at all.
    let mock = serve_raw(|_| Resp::json(200, json!({}))).await;
    assert_eq!(
        local(&mock).all(&[]).await.unwrap_err().to_string(),
        LOCAL_AUTH_REQUIRED
    );
}

#[tokio::test]
async fn a_401_from_local_mcp_is_the_local_auth_message() {
    let mock = serve_raw(|_| Resp::status(401)).await;
    let error = local(&mock).submit(&envelope(&[])).await.unwrap_err();
    assert_eq!(error.to_string(), LOCAL_AUTH_REQUIRED);
}

#[tokio::test]
async fn a_switched_or_closed_project_stops_the_write() {
    let other = "019a4000-0000-7000-8000-0000000000ff";
    let mock = serve_raw(move |req| match req.tool().as_deref() {
        Some("whoami") => me(other),
        _ => mcp_data(receipt()),
    })
    .await;
    let error = local(&mock)
        .submit(&envelope(&[]))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains(other) && error.contains(PROJECT), "{error}");
    assert!(mock.tool_calls("submit_contribution").is_empty());

    let mock = serve_raw(|req| match req.tool().as_deref() {
        Some("whoami") => mcp_tool_error("NO_ACTIVE_PROJECT"),
        _ => mcp_data(receipt()),
    })
    .await;
    let error = local(&mock)
        .submit(&envelope(&[]))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("no open project"), "{error}");
    assert!(mock.tool_calls("submit_contribution").is_empty());

    // The project switches between two writes: the second one stops.
    let calls = Arc::new(AtomicUsize::new(0));
    let n = calls.clone();
    let mock = serve_raw(move |req| match req.tool().as_deref() {
        Some("whoami") if n.fetch_add(1, Ordering::SeqCst) == 0 => me(PROJECT),
        Some("whoami") => me(other),
        _ => mcp_data(receipt()),
    })
    .await;
    let api = local(&mock);
    api.submit(&envelope(&[])).await.unwrap();
    assert!(api.submit(&envelope(&[])).await.is_err());
    assert_eq!(mock.tool_calls("submit_contribution").len(), 1);
}

#[tokio::test]
async fn a_flaky_whoami_is_tried_once_more() {
    let calls = Arc::new(AtomicUsize::new(0));
    let n = calls.clone();
    let mock = serve_raw(move |req| match req.tool().as_deref() {
        Some("whoami") if n.fetch_add(1, Ordering::SeqCst) == 0 => Resp::status(503),
        Some("whoami") => me(PROJECT),
        _ => mcp_data(receipt()),
    })
    .await;
    local(&mock).submit(&envelope(&[])).await.unwrap();
    assert_eq!(mock.tool_calls("whoami").len(), 2);

    let mock = serve_raw(|req| match req.tool().as_deref() {
        Some("whoami") => Resp::status(503),
        _ => mcp_data(receipt()),
    })
    .await;
    assert_eq!(
        local(&mock).submit(&envelope(&[])).await.unwrap_err(),
        ApiError::Http(503)
    );
    assert_eq!(mock.tool_calls("whoami").len(), 2);
    assert!(mock.tool_calls("submit_contribution").is_empty());
}

#[tokio::test]
async fn a_truncated_receipt_is_read_back_and_never_resubmitted() {
    let mock = serve_raw(|req| match req.tool().as_deref() {
        Some("whoami") => me(PROJECT),
        Some("submit_contribution") => truncated(),
        _ => mcp_data(receipt()),
    })
    .await;
    let got = local(&mock).submit(&envelope(&[])).await.unwrap();
    assert_eq!(got.node_ids, ["n1"]);
    assert_eq!(mock.tool_calls("submit_contribution").len(), 1);
    let status = mock.tool_calls("get_contribution_status");
    assert_eq!(
        status[0].json()["params"]["arguments"],
        json!({"contribution_id": "c1"})
    );

    // The stored receipt is cut too: stop, do not resubmit.
    let mock = serve_raw(|req| match req.tool().as_deref() {
        Some("whoami") => me(PROJECT),
        _ => truncated(),
    })
    .await;
    let error = local(&mock)
        .submit(&envelope(&[]))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("was applied but its receipt could not be read"),
        "{error}"
    );
    assert_eq!(mock.tool_calls("submit_contribution").len(), 1);

    // Not recorded: the truncation error stands.
    let mock = serve_raw(|req| match req.tool().as_deref() {
        Some("whoami") => me(PROJECT),
        Some("submit_contribution") => truncated(),
        _ => mcp_tool_error("NOT_FOUND"),
    })
    .await;
    let error = local(&mock)
        .submit(&envelope(&[]))
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(error, "Graph MCP submit_contribution: response truncated");
}

#[tokio::test]
async fn local_tool_errors_halve_only_on_internal() {
    let submits = Arc::new(AtomicUsize::new(0));
    let n = submits.clone();
    let mock = serve_raw(move |req| match req.tool().as_deref() {
        Some("whoami") => me(PROJECT),
        Some("submit_contribution") if n.fetch_add(1, Ordering::SeqCst) == 0 => {
            mcp_tool_error("INTERNAL")
        }
        Some("submit_contribution") => applied(&req.contribution()),
        _ => mcp_tool_error("NOT_FOUND"),
    })
    .await;
    let out = submit_batch(&local(&mock), &five_nodes(), envelope)
        .await
        .unwrap();
    assert_eq!(out.iter().map(|(i, _)| i.len()).collect::<Vec<_>>(), [3, 2]);

    for code in ["INVALID_REQUEST", "NO_ACTIVE_PROJECT", "NOT_FOUND"] {
        let mock = serve_raw(move |req| match req.tool().as_deref() {
            Some("whoami") => me(PROJECT),
            _ => mcp_tool_error(code),
        })
        .await;
        let error = submit_batch(&local(&mock), &five_nodes(), envelope)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Graph MCP submit_contribution: {code}")
        );
        assert_eq!(mock.tool_calls("submit_contribution").len(), 1, "{code}");
    }

    // A numeric JSON-RPC error is a plain failure, never a halving.
    let mock = serve_raw(|req| match req.tool().as_deref() {
        Some("whoami") => me(PROJECT),
        _ => Resp::json(
            200,
            json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32602, "message": "bad params"}}),
        ),
    })
    .await;
    let error = submit_batch(&local(&mock), &five_nodes(), envelope)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Graph MCP submit_contribution: bad params"
    );
    assert_eq!(mock.tool_calls("submit_contribution").len(), 1);
}

#[tokio::test]
async fn local_calls_carry_the_project_binding_and_hosted_calls_do_not() {
    let mock = serve_raw(|req| match req.tool().as_deref() {
        Some("whoami") => me(PROJECT),
        _ => mcp_data(receipt()),
    })
    .await;
    let api = ContextApi::new(
        &mock.url,
        &PROJECT.to_uppercase(),
        Token::new(""),
        ContextApiOptions {
            local: true,
            ..ContextApiOptions::default()
        },
    )
    .unwrap();
    api.submit(&envelope(&[])).await.unwrap();
    let seen = mock.seen();
    assert_eq!(seen.len(), 2);
    for r in &seen {
        assert_eq!(
            r.headers.get("x-cboard-project").map(String::as_str),
            Some(PROJECT),
            "{:?}",
            r.tool()
        );
    }

    let mock = serve_raw(|_| mcp_data(receipt())).await;
    let hosted = ContextApi::new(
        &mock.url,
        PROJECT,
        Token::new("t"),
        ContextApiOptions::default(),
    )
    .unwrap();
    hosted.submit(&envelope(&[])).await.unwrap();
    assert!(mock
        .seen()
        .iter()
        .all(|r| !r.headers.contains_key("x-cboard-project")));
}

#[tokio::test]
async fn a_missing_or_refused_bound_project_stops_the_write_clearly() {
    for (code, want) in [
        ("PROJECT_NOT_FOUND", "is not on the local server"),
        ("BAD_PROJECT", "refused project"),
    ] {
        let mock = serve_raw(move |req| match req.tool().as_deref() {
            Some("whoami") => mcp_tool_error(code),
            _ => mcp_data(receipt()),
        })
        .await;
        let error = local(&mock)
            .submit(&envelope(&[]))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(want) && error.contains(PROJECT), "{error}");
        assert!(mock.tool_calls("submit_contribution").is_empty());
    }
}
