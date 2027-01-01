//! PDF import and page rendering over HTTP (#285). The `pdf` tests need the feature:
//! `cargo test -p cboard-server --features pdf`. Without it only the 501 path runs.

mod common;
use axum::{body::Body, http::header};
use common::*;

fn upload(
    app: &TestApp,
    path: &str,
    bytes: Vec<u8>,
    content_type: &str,
) -> axum::http::Request<Body> {
    let mut req = app.request("POST", path, None);
    *req.body_mut() = Body::from(bytes);
    req.headers_mut()
        .insert(header::CONTENT_TYPE, content_type.parse().unwrap());
    req
}

#[cfg(not(feature = "pdf"))]
#[tokio::test]
async fn without_the_pdf_feature_both_routes_answer_501() {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("P").await;
    let req = upload(
        &app,
        &format!("/v1/projects/{p}/pdf"),
        pdf::tiny_pdf(&[(612.0, 792.0)]),
        "application/pdf",
    );
    let r = app.send(req).await;
    assert_eq!((r.status, r.error().0.as_str()), (501, "PDF_UNSUPPORTED"));
    let r = app
        .get(&format!("/v1/projects/{p}/pdf/{}/page/0", "a".repeat(64)))
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (501, "PDF_UNSUPPORTED"));
}

#[cfg(feature = "pdf")]
mod with_pdf {
    use super::*;
    use cboard_server::pdf::{self as srv, Hook, PdfService};
    use pdf::{png_size, tiny_pdf};
    use serde_json::{json, Value};
    use std::{sync::Arc, time::Duration};

    /// For tests that are not about the time limit: a busy computer draws slowly.
    const LONG: Duration = Duration::from_secs(300);

    async fn owner_app() -> (TestApp, String) {
        let mut app = TestApp::new();
        app.login().await;
        let p = app.project("Pdf").await;
        (app, p)
    }

    fn svc(app: &TestApp) -> &PdfService {
        &app.state.as_ref().unwrap().pdf
    }

    async fn import(app: &mut TestApp, p: &str, query: &str, bytes: Vec<u8>) -> Resp {
        let req = upload(
            app,
            &format!("/v1/projects/{p}/pdf{query}"),
            bytes,
            "application/pdf",
        );
        app.send(req).await
    }

    fn rows<'a>(v: &'a Value, kind: &str) -> Vec<&'a Value> {
        let mut r: Vec<&Value> = v["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["kind"] == kind)
            .collect();
        r.sort_by_key(|n| n["position"].as_i64());
        r
    }

    #[tokio::test]
    async fn import_builds_the_document_and_pages_render_from_the_cache() {
        let (mut app, p) = owner_app().await;
        svc(&app).set_timeout(LONG);
        let r = app
            .post(
                &format!("/v1/projects/{p}/scene/ops"),
                json!([{"op": "create", "kind": "NotebookDoc", "client_id": "nb"}]),
            )
            .await;
        let nb = r.json()["created"][0]["node_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let bytes = tiny_pdf(&[(612.0, 792.0), (300.0, 400.0)]);
        let r = import(
            &mut app,
            &p,
            &format!("?notebook={nb}&title=Two.pdf"),
            bytes.clone(),
        )
        .await;
        assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
        let out = r.json();
        let asset = out["asset"].as_str().unwrap().to_owned();
        assert_eq!(asset.len(), 64);
        assert_eq!(
            (out["page_count"].clone(), out["notebook"].clone()),
            (json!(2), json!(nb))
        );
        assert_eq!(out["pages"].as_array().unwrap().len(), 2);

        // Node structure and sizes in world px (pt x 96/72).
        let tree = app
            .get(&format!("/v1/projects/{p}/scene?root={nb}"))
            .await
            .json();
        let docs = rows(&tree, "PdfDocument");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0]["parent"], nb.as_str());
        assert_eq!(docs[0]["id"], out["document"]);
        assert_eq!(docs[0]["meta"]["asset"], asset.as_str());
        assert_eq!(docs[0]["meta"]["page_count"], 2);
        assert_eq!(docs[0]["meta"]["title"], "Two.pdf");
        let pages = rows(&tree, "PdfPage");
        assert_eq!(pages.len(), 2);
        assert!(pages.iter().all(|pg| pg["parent"] == docs[0]["id"]));
        let dims = |pg: &Value| {
            (
                pg["meta"]["index"].clone(),
                pg["meta"]["w"].clone(),
                pg["meta"]["h"].clone(),
            )
        };
        assert_eq!(dims(pages[0]), (json!(0), json!(816.0), json!(1056.0)));
        assert_eq!(dims(pages[1]), (json!(1), json!(400.0), json!(533.33)));
        let kind: String = app
            .db
            .reader()
            .unwrap()
            .query_row(
                "SELECT asset_kind FROM project_assets WHERE project_id = ?1 AND sha256 = ?2",
                [&p, &asset],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kind, "pdf");

        // Render page 0: a PNG of the expected size; the second request is a cache hit.
        let url = format!("/v1/projects/{p}/pdf/{asset}/page/0");
        let r = app.get(&format!("{url}?scale=1")).await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(r.header("content-type"), Some("image/png"));
        assert_eq!(png_size(&r.body), (816, 1056));
        assert_eq!((svc(&app).renders(), svc(&app).page_hits()), (1, 0));
        let again = app.get(&url).await;
        assert_eq!(again.body, r.body);
        assert_eq!((svc(&app).renders(), svc(&app).page_hits()), (1, 1));
        // Scales snap to a bucket: 2.01 is the 2.0 render.
        let r = app.get(&format!("{url}?scale=2")).await;
        assert_eq!(png_size(&r.body), (1632, 2112));
        let r = app.get(&format!("{url}?scale=2.01")).await;
        assert_eq!(r.status, 200);
        assert_eq!((svc(&app).renders(), svc(&app).page_hits()), (2, 2));
        // A huge scale is clamped to 4096 px on the long side.
        let r = app.get(&format!("{url}?scale=50")).await;
        let (w, h) = png_size(&r.body);
        assert!(h <= 4096 && w <= 4096 && h > 3000, "{w}x{h}");
        let r = app
            .get(&format!("/v1/projects/{p}/pdf/{asset}/page/1"))
            .await;
        assert_eq!(png_size(&r.body), (400, 533));

        // Out of range, unknown asset, bad ids.
        let r = app
            .get(&format!("/v1/projects/{p}/pdf/{asset}/page/2"))
            .await;
        assert_eq!(r.status, 404);
        let r = app
            .get(&format!("/v1/projects/{p}/pdf/{}/page/0", "b".repeat(64)))
            .await;
        assert_eq!(r.status, 404);
        for bad in [
            "XYZ/page/0".to_owned(),
            format!("{asset}/page/x"),
            format!("{asset}/page/0?scale=0"),
        ] {
            let r = app.get(&format!("/v1/projects/{p}/pdf/{bad}")).await;
            assert_eq!(r.status, 400, "{bad}");
        }

        // Without `notebook` a new one is made; the same bytes are stored once.
        let r = import(&mut app, &p, "", bytes).await;
        assert_eq!(r.status, 201);
        let fresh = r.json();
        assert_ne!(fresh["notebook"], json!(nb));
        assert_eq!(fresh["asset"], asset.as_str());
        let n: i64 = app
            .db
            .reader()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM project_assets WHERE project_id = ?1",
                [&p],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
        let all = app.get(&format!("/v1/projects/{p}/scene")).await.json();
        let nbs = rows(&all, "NotebookDoc");
        let made = nbs.iter().find(|n| n["id"] == fresh["notebook"]).unwrap();
        assert_eq!(made["meta"]["title"], "PDF");
        assert_eq!(made["meta"]["format"], "notebook");
    }

    #[tokio::test]
    async fn bad_uploads_are_refused_before_rendering() {
        let (mut app, p) = owner_app().await;
        let path = format!("/v1/projects/{p}/pdf");
        let r = import(&mut app, &p, "", b"hello".to_vec()).await;
        assert_eq!((r.status, r.error().0.as_str()), (422, "PDF_INVALID"));
        let r = import(&mut app, &p, "", b"%PDF-1.4 garbage".to_vec()).await;
        assert_eq!((r.status, r.error().0.as_str()), (422, "PDF_INVALID"));
        let req = upload(&app, &path, tiny_pdf(&[(10.0, 10.0)]), "application/json");
        assert_eq!(app.send(req).await.status, 415);
        // A huge MediaBox is refused at parse time; nothing renders.
        let r = import(
            &mut app,
            &p,
            "",
            tiny_pdf(&[(612.0, 792.0), (20_000.0, 500.0)]),
        )
        .await;
        assert_eq!((r.status, r.error().0.as_str()), (422, "PDF_TOO_LARGE"));
        assert_eq!(svc(&app).renders(), 0);
        let r = import(&mut app, &p, "?notebook=nope", tiny_pdf(&[(10.0, 10.0)])).await;
        assert_eq!(r.status, 400);
        // Over 50 MiB: 413 before parsing.
        let mut big = b"%PDF-".to_vec();
        big.resize(srv::MAX_UPLOAD + 1, b' ');
        let r = import(&mut app, &p, "", big).await;
        assert_eq!(r.status, 413);
        // Nothing reached the scene or the assets.
        let n: i64 = app
            .db
            .reader()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM project_assets WHERE project_id = ?1",
                [&p],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn auth_matrix() {
        let (mut app, mine) = owner_app().await;
        let other = app.other_user("Other");
        let (theirs, _, _) = app.project_of(&other, "Theirs", "private");
        let bytes = tiny_pdf(&[(100.0, 100.0)]);

        // Member (editor) imports and renders.
        app.set_role(&theirs, &app.user.clone(), Some("editor"));
        let r = import(&mut app, &theirs, "", bytes.clone()).await;
        assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
        let asset = r.json()["asset"].as_str().unwrap().to_owned();
        let page = format!("/v1/projects/{theirs}/pdf/{asset}/page/0");
        assert_eq!(app.get(&page).await.status, 200);

        // Viewer renders but cannot import.
        app.set_role(&theirs, &app.user.clone(), Some("viewer"));
        let r = import(&mut app, &theirs, "", bytes.clone()).await;
        assert_eq!((r.status, r.error().0.as_str()), (403, "FORBIDDEN"));
        assert_eq!(app.get(&page).await.status, 200);

        // Outsider: neither, even with the page cached.
        app.set_role(&theirs, &app.user.clone(), None);
        assert_eq!(
            import(&mut app, &theirs, "", bytes.clone()).await.status,
            404
        );
        assert_eq!(app.get(&page).await.status, 404);
        // Another project cannot read this asset through its own id.
        let r = app
            .get(&format!("/v1/projects/{mine}/pdf/{asset}/page/0"))
            .await;
        assert_eq!(r.status, 404);

        // Bad origin, missing CSRF, anonymous.
        let path = format!("/v1/projects/{mine}/pdf");
        let mut req = upload(&app, &path, bytes.clone(), "application/pdf");
        req.headers_mut()
            .insert("origin", "http://evil.example".parse().unwrap());
        let r = app.send(req).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (403, "CROSS_SITE_REJECTED")
        );
        let csrf = app.csrf.take();
        let r = import(&mut app, &mine, "", bytes.clone()).await;
        assert_eq!((r.status, r.error().0.as_str()), (403, "CSRF_REJECTED"));
        app.csrf = csrf;
        let anon = axum::http::Request::builder()
            .method("POST")
            .uri(&path)
            .header("host", HOST)
            .header("origin", ORIGIN)
            .header("content-type", "application/pdf")
            .body(Body::from(bytes))
            .unwrap();
        assert_eq!(app.send(anon).await.status, 401);
    }

    #[tokio::test]
    async fn a_panicking_or_stuck_render_fails_and_keeps_permits_counted() {
        let (mut app, p) = owner_app().await;
        let r = import(&mut app, &p, "", tiny_pdf(&[(200.0, 200.0)])).await;
        let asset = r.json()["asset"].as_str().unwrap().to_owned();
        let url = format!("/v1/projects/{p}/pdf/{asset}/page/0");
        assert_eq!(svc(&app).available_permits(), srv::MAX_CONCURRENT);

        svc(&app).set_hook(Some(Hook::Panic));
        let r = app.get(&format!("{url}?scale=1")).await;
        assert_eq!((r.status, r.error().0.as_str()), (422, "PDF_INVALID"));
        assert_eq!(svc(&app).available_permits(), srv::MAX_CONCURRENT);

        svc(&app).set_hook(Some(Hook::Sleep(Duration::from_secs(3))));
        svc(&app).set_timeout(Duration::from_millis(100));
        let r = app.get(&format!("{url}?scale=2")).await;
        assert_eq!((r.status, r.error().0.as_str()), (503, "PDF_BUSY"));
        // The stuck thread still holds its permit.
        assert_eq!(svc(&app).available_permits(), srv::MAX_CONCURRENT - 1);
        // Asking again does not take the other one, so other files can still be read.
        let r = app.get(&format!("{url}?scale=1")).await;
        assert_eq!((r.status, r.error().0.as_str()), (503, "PDF_SLOW"));
        assert_eq!(svc(&app).available_permits(), srv::MAX_CONCURRENT - 1);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while svc(&app).available_permits() < srv::MAX_CONCURRENT
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(svc(&app).available_permits(), srv::MAX_CONCURRENT);

        svc(&app).set_hook(None);
        svc(&app).set_timeout(LONG);
        // What was done too late is there for the next request.
        let (renders, hits) = (svc(&app).renders(), svc(&app).page_hits());
        assert_eq!(app.get(&format!("{url}?scale=2")).await.status, 200);
        assert_eq!(
            (svc(&app).renders(), svc(&app).page_hits()),
            (renders, hits + 1)
        );
        assert_eq!(app.get(&url).await.status, 200);
    }

    #[tokio::test]
    async fn the_page_cache_evicts_under_a_tiny_budget() {
        let doc =
            Arc::new(srv::parse(Arc::new(tiny_pdf(&[(100.0, 100.0), (100.0, 100.0)]))).unwrap());
        // Too small for any PNG: every request renders.
        let none = PdfService::new(1);
        for _ in 0..2 {
            assert!(none.cached_page("a", 0, 100).is_none());
            none.render("a", Arc::clone(&doc), 0, 100).await.unwrap();
        }
        assert_eq!(none.renders(), 2);
        // Room for one page: the second page evicts the first.
        let one_len = none
            .render("a", Arc::clone(&doc), 0, 100)
            .await
            .unwrap()
            .len();
        let one = PdfService::new(one_len + one_len / 2);
        one.render("a", Arc::clone(&doc), 0, 100).await.unwrap();
        assert!(one.cached_page("a", 0, 100).is_some());
        one.render("a", Arc::clone(&doc), 1, 100).await.unwrap();
        assert!(one.cached_page("a", 0, 100).is_none());
        assert!(one.cached_page("a", 1, 100).is_some());
        assert_eq!((one.renders(), one.page_hits()), (2, 2));
    }
    /// The cache counts a PNG by its length, so spare room would be memory beyond the budget.
    #[tokio::test]
    async fn a_cached_page_holds_no_spare_room() {
        let doc = Arc::new(srv::parse(Arc::new(tiny_pdf(&[(612.0, 792.0)]))).unwrap());
        let svc = PdfService::default();
        svc.set_timeout(LONG);
        let png = svc.render("a", doc, 0, 200).await.unwrap();
        assert_eq!(png.capacity(), png.len());
    }

    #[tokio::test]
    async fn the_caches_are_freed_only_after_an_idle_time() {
        let doc = Arc::new(srv::parse(Arc::new(tiny_pdf(&[(100.0, 100.0)]))).unwrap());
        let svc = PdfService::default();
        svc.keep_doc("a", Arc::clone(&doc));
        let png = svc.render("a", Arc::clone(&doc), 0, 100).await.unwrap();
        let held = svc.cached_bytes();
        assert!(held > 0);
        assert_eq!(svc.free_idle(std::time::Duration::from_secs(3600)), 0);
        assert_eq!(svc.cached_bytes(), held);
        assert_eq!(svc.free_idle(std::time::Duration::ZERO), held);
        assert_eq!(svc.cached_bytes(), 0);
        assert!(svc.doc("a").is_none() && svc.cached_page("a", 0, 100).is_none());
        // What is in use stays usable, and is cached again.
        assert!(png.starts_with(b"\x89PNG"));
        svc.render("a", doc, 0, 100).await.unwrap();
        assert!(svc.cached_page("a", 0, 100).is_some());
    }
}
