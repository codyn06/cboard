//! The server has no web pages: the root is a short note, and everything outside the API is a
//! JSON 404, including the routes the web app used until 0.4.0.

mod common;
use axum::{body::Body, http::Request};
use cboard_server::{build_app, ServerConfig};
use common::*;
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn http_root_is_a_plain_note() {
    let mut app = TestApp::new();
    let r = app.get("/").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("text/plain; charset=utf-8"));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert!(r.set_cookies().is_empty(), "the note starts no session");
    let text = String::from_utf8(r.body).unwrap();
    assert!(text.contains("desktop app"), "{text}");
    let r = app.call("POST", "/", Some(json!({}))).await;
    assert_eq!((r.status, r.error().0.as_str()), (404, "NOT_FOUND"));
}

#[tokio::test]
async fn http_root_refuses_a_foreign_host() {
    let mut app = TestApp::new();
    let req = Request::builder()
        .uri("/")
        .header(axum::http::header::HOST, "evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.send(req).await.status, 403);
}

#[tokio::test]
async fn http_removed_web_routes_are_json_404s() {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Old").await;
    let (human, _) = app.boards_of(&p);
    for path in [
        "/index.html".to_owned(),
        "/next".to_owned(),
        "/next/".to_owned(),
        "/projects/abc".to_owned(),
        "/v1/nothing".to_owned(),
        format!("/ws/boards/{human}"),
        format!("/v1/projects/{p}/boards"),
        format!("/v1/projects/{p}/journal"),
    ] {
        let r = app.get(&path).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (404, "NOT_FOUND"),
            "{path}"
        );
        assert_eq!(
            r.header("content-type"),
            Some("application/json; charset=utf-8"),
            "{path}"
        );
    }
    let r = app
        .post(
            &format!("/v1/projects/{p}/journal"),
            json!({"kind": "note", "title": "n"}),
        )
        .await;
    assert_eq!(r.status, 404);
    assert_eq!(app.get("/healthz").await.json(), json!({"ok": true}));
}

#[tokio::test]
async fn http_startup_rejects_weak_keys_and_ttls() {
    let db = Arc::new(cboard_storage::Db::open_in_memory().unwrap());
    let weak = ServerConfig::new(db.clone(), vec![1u8; 8], "u".into());
    assert!(build_app(weak).is_err());
    let mut cfg = ServerConfig::new(db, vec![1u8; 32], "u".into());
    cfg.session_ttl_secs = 90_000;
    assert!(build_app(cfg).is_err());
}
