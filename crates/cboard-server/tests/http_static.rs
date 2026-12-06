//! Static web serving: SPA fallback, reserved prefixes, traversal, startup errors.

mod common;
use axum::{body::Body, http::Request};
use cboard_server::{build_app, ServerConfig};
use common::*;
use serde_json::json;
use std::sync::Arc;

fn bundle() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("assets")).unwrap();
    std::fs::write(
        d.path().join("index.html"),
        "<!doctype html><title>cboard</title>",
    )
    .unwrap();
    std::fs::write(d.path().join("assets/app-abc123.js"), "console.log(1)").unwrap();
    std::fs::write(d.path().join("favicon.svg"), "<svg/>").unwrap();
    d
}

async fn app_with(bundle: &tempfile::TempDir) -> TestApp {
    TestApp::with_web(Some(bundle.path().to_path_buf()))
}

#[tokio::test]
async fn http_static_serves_index_with_a_session_cookie() {
    let b = bundle();
    let mut app = app_with(&b).await;
    let r = app.get("/").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(r.header("cache-control"), Some("no-cache"));
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        r.set_cookies().len(),
        1,
        "the first page load mints the session (spec 8.1 item 1)"
    );
    // The cookie is the session /v1/session then reports; with a cookie, no new one is minted.
    let first = app.get("/v1/session").await;
    assert!(first.set_cookies().is_empty());
    let again = app.get("/").await;
    assert!(again.set_cookies().is_empty());
}

#[tokio::test]
async fn http_static_spa_fallback_and_assets() {
    let b = bundle();
    let mut app = app_with(&b).await;
    for path in ["/projects/abc", "/p/x/y/z", "/index.html", "/boards"] {
        let r = app.get(path).await;
        assert_eq!(
            (r.status, r.header("content-type")),
            (200, Some("text/html; charset=utf-8")),
            "{path}"
        );
    }
    let r = app.get("/assets/app-abc123.js").await;
    assert_eq!(
        r.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        r.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert!(r.set_cookies().is_empty(), "only index.html mints");
    assert_eq!(r.body, b"console.log(1)");
    assert_eq!(
        app.get("/favicon.svg").await.header("content-type"),
        Some("image/svg+xml")
    );
    // A missing file with an extension is a 404, not the app shell.
    let r = app.get("/assets/missing.js").await;
    assert_eq!((r.status, r.error().0.as_str()), (404, "NOT_FOUND"));
}

#[tokio::test]
async fn http_static_does_not_shadow_reserved_prefixes() {
    let b = bundle();
    let mut app = app_with(&b).await;
    for path in ["/v1/nothing", "/mcp/p/abc", "/ws/boards/x", "/v1"] {
        let r = app.get(path).await;
        assert_eq!(r.status, 404, "{path}");
        assert_eq!(
            r.header("content-type"),
            Some("application/json; charset=utf-8"),
            "{path} is JSON, not index.html"
        );
    }
    // /mcp is the MCP endpoint (ticket 4a): POST only, never the app shell.
    let r = app.get("/mcp").await;
    assert_eq!(
        (r.status, r.json()),
        (405, json!({"code": "METHOD_NOT_ALLOWED"}))
    );
    // Look-alikes are ordinary app routes.
    for path in ["/v1x", "/wsx", "/mcpx"] {
        assert_eq!(
            app.get(path).await.header("content-type"),
            Some("text/html; charset=utf-8"),
            "{path}"
        );
    }
    let r = app.get("/healthz").await;
    assert_eq!(r.json(), json!({"ok": true}));
}

#[tokio::test]
async fn http_static_head_and_methods() {
    let b = bundle();
    let mut app = app_with(&b).await;
    let head = app.call("HEAD", "/", None).await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(head.header("content-length"), Some("36"));
    let r = app.call("POST", "/", Some(json!({}))).await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (405, "METHOD_NOT_ALLOWED")
    );
}

#[tokio::test]
async fn http_static_refuses_path_traversal() {
    let b = bundle();
    let secret = b.path().parent().unwrap().join("cboard-secret.txt");
    std::fs::write(&secret, "secret").unwrap();
    let mut app = app_with(&b).await;
    for path in [
        "/../cboard-secret.txt",
        "/%2e%2e/cboard-secret.txt",
        "/assets/..%2f..%2fcboard-secret.txt",
        "/assets/%2e%2e/%2e%2e/cboard-secret.txt",
        "/..%5ccboard-secret.txt",
        "/%00",
    ] {
        let req = Request::builder().uri(path).body(Body::empty()).unwrap();
        let r = app.send(req).await;
        assert!(
            !String::from_utf8_lossy(&r.body).contains("secret"),
            "{path} leaked: {}",
            r.status
        );
    }
    std::fs::remove_file(secret).unwrap();
}

#[tokio::test]
async fn http_static_missing_index_is_a_clear_startup_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = cboard_storage::Db::open_in_memory().unwrap();
    let mut cfg = ServerConfig::new(Arc::new(db), vec![1u8; 32], "u".into());
    cfg.web_dist = Some(dir.path().to_path_buf());
    let err = build_app(cfg).unwrap_err().to_string();
    assert!(
        err.contains("no index.html") && err.contains("build:web"),
        "{err}"
    );
}

#[tokio::test]
async fn http_static_api_only_mode_has_no_bundle() {
    let mut app = TestApp::new();
    let r = app.get("/").await;
    assert_eq!(r.status, 404);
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
