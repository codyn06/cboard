//! The `/next` shell bundle: index and SPA fallback, asset caching, the "not built" page, and `/`
//! left to apps/web. Fixtures are TempDir files; no test needs a real wasm build except the
//! ignored one CI runs after `scripts/build-next.sh`.

mod common;
use common::*;

fn next_bundle() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("assets")).unwrap();
    std::fs::write(
        d.path().join("index.html"),
        "<!doctype html><title>cboard next</title>",
    )
    .unwrap();
    std::fs::write(d.path().join("assets/cboard_web-0123abcd.js"), "export{}").unwrap();
    std::fs::write(
        d.path().join("assets/cboard_web_bg-0123abcd.wasm"),
        b"\0asm",
    )
    .unwrap();
    d
}

fn web_bundle() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("index.html"),
        "<!doctype html><title>cboard</title>",
    )
    .unwrap();
    d
}

#[tokio::test]
async fn next_serves_index_and_spa_fallback() {
    let b = next_bundle();
    let mut app = TestApp::with_config(|c| c.next_dist = Some(b.path().to_path_buf()));
    let r = app.get("/next/").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(r.header("cache-control"), Some("no-cache"));
    assert_eq!(r.body, b"<!doctype html><title>cboard next</title>");
    assert_eq!(
        r.set_cookies().len(),
        1,
        "the shell's first load starts the session"
    );
    for path in ["/next/index.html", "/next/canvas", "/next/p/1/x"] {
        let r = app.get(path).await;
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(
            r.body, b"<!doctype html><title>cboard next</title>",
            "{path}"
        );
    }
    let r = app.get("/next").await;
    assert_eq!(r.status, 308);
    assert_eq!(r.header("location"), Some("/next/"));
    let r = app.get("/next?project=foo").await;
    assert_eq!(r.status, 308);
    assert_eq!(r.header("location"), Some("/next/?project=foo"));
    let r = app.get("/next/?x=1").await;
    assert_eq!(r.status, 200, "the slash form is served, not redirected");
    let r = app.get("/next/assets/missing.js").await;
    assert_eq!(r.status, 404);
    let r = app.get("/next/../index.html").await;
    assert_ne!(r.status, 500);
}

#[tokio::test]
async fn next_assets_are_immutable_and_typed() {
    let b = next_bundle();
    let mut app = TestApp::with_config(|c| c.next_dist = Some(b.path().to_path_buf()));
    let r = app.get("/next/assets/cboard_web_bg-0123abcd.wasm").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("application/wasm"));
    assert_eq!(
        r.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert!(r.set_cookies().is_empty(), "only the index mints");
    let r = app.get("/next/assets/cboard_web-0123abcd.js").await;
    assert_eq!(
        r.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
}

#[tokio::test]
async fn root_stays_on_apps_web() {
    let (web, next) = (web_bundle(), next_bundle());
    let mut app = TestApp::with_config(|c| {
        c.web_dist = Some(web.path().to_path_buf());
        c.next_dist = Some(next.path().to_path_buf());
    });
    for path in ["/", "/projects/x", "/nextish"] {
        let r = app.get(path).await;
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(r.body, b"<!doctype html><title>cboard</title>", "{path}");
    }
}

#[tokio::test]
async fn next_not_built_page() {
    let empty = tempfile::tempdir().unwrap();
    let mut app = TestApp::with_config(|c| c.next_dist = Some(empty.path().to_path_buf()));
    for path in ["/next/", "/next/anything"] {
        let r = app.get(path).await;
        assert_eq!(r.status, 503, "{path}");
        assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
        let body = String::from_utf8_lossy(&r.body);
        assert!(
            body.contains(cboard_server::static_files::NEXT_NOT_BUILT_MARKER),
            "{body}"
        );
        assert!(body.contains("scripts/build-next.sh"), "{body}");
    }
}

#[tokio::test]
async fn next_without_override_follows_the_feature() {
    let mut app = TestApp::new();
    let r = app.get("/next/").await;
    if cfg!(feature = "next-ui") {
        // Embedded bundle, or the "not built" page when this build had no dist.
        assert!(r.status == 200 || r.status == 503, "{}", r.status);
    } else {
        assert_eq!(r.status, 501);
    }
}

/// Run by CI after `scripts/build-next.sh`: the binary really embeds the bundle.
#[cfg(feature = "next-ui")]
#[tokio::test]
#[ignore = "needs crates/cboard-web/dist from scripts/build-next.sh"]
async fn embedded_next_index_is_not_empty() {
    let mut app = TestApp::new();
    let r = app.get("/next/").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let body = String::from_utf8_lossy(&r.body);
    assert!(body.contains("<script"), "{body}");
    assert!(!body.contains(cboard_server::static_files::NEXT_NOT_BUILT_MARKER));
}
