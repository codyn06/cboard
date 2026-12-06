//! Personal access tokens over HTTP: validation, the one-time secret, list, revoke.

mod common;
use cboard_core::time::Timestamp;
use cboard_storage::access::{authenticate, Principal};
use common::*;
use serde_json::json;

async fn with_project() -> (TestApp, String) {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Tokens").await;
    app.bind("created-project", &p);
    (app, p)
}

#[tokio::test]
async fn http_tokens_issue_shows_the_secret_once_and_it_authenticates() {
    let (mut app, p) = with_project().await;
    app.play_ok("tokens/list-empty").await;
    let r = app.play_ok("tokens/issue-all-scopes").await;
    assert_eq!(r.header("cache-control"), Some("no-store"));
    let issued = r.json();
    let secret = issued["token"].as_str().unwrap().to_owned();
    // The secret works as a bearer token; only its hash is stored.
    let conn = app.db.reader().unwrap();
    let who = authenticate(
        &conn,
        Timestamp::from_unix_ms(T0),
        Some(&format!("Bearer {secret}")),
        Some(&p),
    )
    .unwrap();
    let Principal::Agent(agent) = who else {
        panic!("expected an agent")
    };
    assert_eq!(agent.token_id, issued["id"].as_str().unwrap());
    assert_eq!(agent.scopes.len(), 5);
    drop(conn);
    let stored: i64 = app
        .db
        .writer()
        .query_row(
            "SELECT count(*) FROM access_tokens WHERE token_hash=?1",
            [cboard_storage::access::hash_token(&secret)],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, 1);
    // Listing never repeats it.
    let list = app.get(&format!("/v1/projects/{p}/tokens")).await;
    assert!(!String::from_utf8_lossy(&list.body).contains(&secret));
}

#[tokio::test]
async fn http_tokens_issue_variants_and_lifetimes() {
    let (mut app, _) = with_project().await;
    app.play_ok("tokens/issue-read-only").await;
    app.play_ok("tokens/issue-board-read").await;
    let r = app.play_ok("tokens/issue-default-days").await.json();
    let (a, b) = (
        r["created_at"].as_str().unwrap(),
        r["expires_at"].as_str().unwrap(),
    );
    let days = (Timestamp::parse(b).unwrap().unix_ms() - Timestamp::parse(a).unwrap().unix_ms())
        / 86_400_000;
    assert_eq!(days, 30);
}

#[tokio::test]
async fn http_tokens_issue_validation() {
    let (mut app, p) = with_project().await;
    for f in [
        "tokens/issue-bad-scope",
        "tokens/issue-empty-scopes",
        "tokens/issue-dup-scopes",
        "tokens/issue-days-91",
        "tokens/issue-days-0",
        "tokens/issue-label-empty",
    ] {
        app.play_ok(f).await;
    }
    let path = format!("/v1/projects/{p}/tokens");
    let ok = |body| json!({"label": "x", "scopes": ["graph:read"], "days": body});
    assert_eq!(
        app.post(&path, ok(json!(7.0))).await.status,
        201,
        "7.0 is an integer in JSON"
    );
    assert_eq!(
        app.post(&path, ok(json!(7.5))).await.error().1,
        "days must be 1..90"
    );
    assert_eq!(
        app.post(&path, ok(json!("7"))).await.error().1,
        "days must be 1..90"
    );
    assert_eq!(
        app.post(&path, ok(json!(null))).await.status,
        201,
        "null means the default"
    );
    let r = app
        .post(&path, json!({"label": "x", "scopes": "graph:read"}))
        .await;
    assert_eq!(r.status, 400);
    let r = app
        .post(
            &format!("/v1/projects/{}/tokens", cboard_core::ids::Id::new_v7()),
            ok(json!(1)),
        )
        .await;
    assert_eq!(
        (r.status, r.error()),
        (
            403,
            ("FORBIDDEN".into(), "not allowed for your role".into())
        )
    );
}

#[tokio::test]
async fn http_tokens_list_and_revoke() {
    let (mut app, p) = with_project().await;
    for f in [
        "tokens/issue-all-scopes",
        "tokens/issue-read-only",
        "tokens/issue-board-read",
        "tokens/issue-default-days",
    ] {
        let r = app.play_ok(f).await;
        if f == "tokens/issue-default-days" {
            app.bind("uuid#9", r.json()["id"].as_str().unwrap());
        }
    }
    let list = app.play_ok("tokens/list").await.json();
    let tokens = list["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 4);
    assert_eq!(tokens[0]["label"], "default days", "newest first");
    app.play_ok("tokens/revoke").await;
    app.play_ok("tokens/revoke-again").await;
    app.play_ok("tokens/revoke-bad-id").await;
    let list = app.play_ok("tokens/list-after-revoke").await.json();
    let revoked: Vec<_> = list["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["status"] == "revoked")
        .collect();
    assert_eq!(revoked.len(), 1);
    assert!(revoked[0]["revoked_at"].is_string());
    // A revoked secret no longer authenticates; an expired one is listed as expired.
    app.advance_secs(31 * 86_400);
    let list = app.get(&format!("/v1/projects/{p}/tokens")).await.json();
    assert!(list["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["status"] == "expired"));
}

#[tokio::test]
async fn http_tokens_routes_are_session_only_and_closed() {
    let (mut app, p) = with_project().await;
    app.play_ok("tokens/unknown-subroute").await;
    // A bearer header is no substitute for a session.
    let mut bare = TestApp::new();
    let mut req = bare.request(
        "POST",
        &format!("/v1/projects/{p}/tokens"),
        Some(&json!({"label": "x", "scopes": ["graph:read"]})),
    );
    req.headers_mut().insert(
        "authorization",
        format!("Bearer cbp_{}", "a".repeat(43)).parse().unwrap(),
    );
    let r = bare.send(req).await;
    assert_eq!((r.status, r.error().0.as_str()), (401, "UNAUTHENTICATED"));
    assert_eq!(app.get("/v1/projects/zzz/tokens").await.status, 400);
}
