//! Session, CSRF, cross-site and routing behaviour (ticket 3a acceptance criteria, spec 2 and 8.1).

mod common;
use axum::{body::Body, http::Request};
use common::*;
use serde_json::json;

#[tokio::test]
async fn http_healthz() {
    let mut app = TestApp::new();
    let r = app.get("/healthz").await;
    assert_eq!((r.status, r.json()), (200, json!({"ok": true})));
    let r = app.post("/healthz", json!({})).await;
    assert_eq!(r.status, 405);
    assert_eq!(r.header("allow"), Some("GET"));
    assert!(r.body.is_empty());
}

#[tokio::test]
async fn http_auth_config_is_404() {
    let mut app = TestApp::new();
    app.play_ok("session/auth-config").await;
}

#[tokio::test]
async fn http_session_mints_a_cookie_with_the_documented_body() {
    let mut app = TestApp::new();
    let r = app.get("/v1/session").await;
    check("session/get-session", &r);
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 1);
    let c = &cookies[0];
    assert!(c.starts_with("cboard_session=v1."), "{c}");
    for part in ["Path=/", "Max-Age=28800", "HttpOnly", "SameSite=Strict"] {
        assert!(c.contains(part), "{part} in {c}");
    }
    assert!(!c.contains("Secure"));
    let b = r.json();
    assert_eq!(b["principal_id"], app.user.as_str());
    assert_eq!(b["email"], json!(null));
    assert_eq!(b["display_name"], "You");
    assert_eq!(b["expires_at"].as_i64().unwrap(), T0 / 1000 + 8 * 3600);
    assert_eq!(r.header("cache-control"), Some("no-store"));
}

#[tokio::test]
async fn http_session_existing_cookie_keeps_the_same_session() {
    let mut app = TestApp::new();
    let first = app.login().await;
    app.advance_secs(60);
    let r = app.get("/v1/session").await;
    assert_eq!(r.status, 200);
    assert!(r.set_cookies().is_empty(), "no refresh");
    let second = r.json();
    assert_eq!(first["session_id"], second["session_id"]);
    assert_eq!(first["csrf_token"], second["csrf_token"]);
    assert_eq!(first["expires_at"], second["expires_at"]);
}

#[tokio::test]
async fn http_session_garbage_cookie_is_replaced() {
    let mut app = TestApp::new();
    app.cookie = Some("garbage".into());
    let r = app.get("/v1/session").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.set_cookies().len(), 1);
}

#[tokio::test]
async fn http_session_expires_after_its_ttl() {
    let mut app = TestApp::new();
    let first = app.login().await;
    app.advance_secs(8 * 3600 + 1);
    let r = app.post("/v1/projects", json!({"title": "late"})).await;
    assert_eq!((r.status, r.error().0.as_str()), (401, "UNAUTHENTICATED"));
    let next = app.get("/v1/session").await;
    assert_eq!(next.status, 200);
    assert_ne!(next.json()["session_id"], first["session_id"]);
}

#[tokio::test]
async fn http_session_for_another_principal_is_refused() {
    // A cookie signed with our key but naming a user that is not the local user proves nothing.
    let mut app = TestApp::new();
    let key = cboard_server::session::SessionKey::new(vec![9u8; 32]).unwrap();
    let other = cboard_core::ids::Id::new_v7().to_string();
    let m = key.mint(&other, T0 / 1000, 3600).unwrap();
    app.cookie = Some(m.cookie_value);
    app.csrf = Some(key.csrf_token(&m.claims.session_id));
    let r = app.post("/v1/projects", json!({"title": "x"})).await;
    assert_eq!((r.status, r.error().0.as_str()), (401, "UNAUTHENTICATED"));
}

#[tokio::test]
async fn http_cookie_is_minted_by_any_get_under_v1() {
    for path in [
        "/v1/graph/projects",
        "/v1/nothing-here",
        "/v1/auth/config",
        "/v1/device/projects",
    ] {
        let mut app = TestApp::new();
        let r = app.get(path).await;
        assert_eq!(r.set_cookies().len(), 1, "{path}: {}", r.status);
    }
}

#[tokio::test]
async fn http_logout_clears_the_cookie_and_the_next_get_starts_a_new_session() {
    let mut app = TestApp::new();
    let first = app.login().await;
    let r = app.play_ok("session/logout").await;
    assert_eq!(r.json(), json!({"ok": true}));
    assert!(r.set_cookies()[0].contains("Max-Age=0"));
    assert!(app.cookie.is_none());
    let second = app.get("/v1/session").await.json();
    assert_ne!(first["session_id"], second["session_id"]);
}

#[tokio::test]
async fn http_mutation_without_session_is_401() {
    let mut app = TestApp::new();
    app.play_ok("session/mutation-no-session").await;
}

#[tokio::test]
async fn http_mutation_without_or_with_wrong_csrf_is_403() {
    let mut app = TestApp::new();
    app.login().await;
    app.csrf = None;
    app.play_ok("session/mutation-no-csrf").await;
    app.csrf = Some("not-the-token".into());
    let r = app.post("/v1/projects", json!({"title": "x"})).await;
    assert_eq!(
        r.error(),
        (
            "CSRF_REJECTED".into(),
            "missing or invalid x-cboard-csrf header".into()
        )
    );
    // A token for another session does not fit either.
    let mut other = TestApp::new();
    let theirs = other.login().await["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();
    app.csrf = Some(theirs);
    assert_eq!(
        app.post("/v1/projects", json!({"title": "x"})).await.status,
        403
    );
}

#[tokio::test]
async fn http_cross_site_requests_are_refused() {
    let mut app = TestApp::new();
    app.login().await;
    app.play_ok("session/mutation-bad-origin").await;
    app.play_ok("session/mutation-sec-fetch-cross-site").await;
    app.play_ok("session/mutation-no-origin-no-fetch-site")
        .await;
    // Cross-site is refused for reads too.
    let req = Request::builder()
        .uri("/v1/session")
        .header(axum::http::header::HOST, HOST)
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap();
    let r = app.send(req).await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (403, "CROSS_SITE_REJECTED")
    );
}

#[tokio::test]
async fn http_same_origin_fetch_metadata_without_origin_is_accepted() {
    let mut app = TestApp::new();
    app.login().await;
    let mut req = app.request("POST", "/v1/projects", Some(&json!({"title": "meta"})));
    req.headers_mut().remove("origin");
    req.headers_mut()
        .insert("sec-fetch-site", "same-origin".parse().unwrap());
    assert_eq!(app.send(req).await.status, 201);
}

#[tokio::test]
async fn http_body_checks_run_content_type_then_json_then_size() {
    let mut app = TestApp::new();
    app.login().await;
    app.play_ok("session/mutation-wrong-content-type").await;
    app.play_ok("session/mutation-bad-json").await;
    let r = app.play_ok("session/mutation-body-too-large").await;
    assert_eq!(r.header("connection"), Some("close"));
}

#[tokio::test]
async fn http_wrong_method_is_405() {
    let mut app = TestApp::new();
    app.login().await;
    app.play_ok("session/put-unsupported").await;
    app.play_ok("session/patch-unsupported").await;
    app.play_ok("session/delete-unsupported").await;
    for method in ["OPTIONS", "TRACE"] {
        let r = app.call(method, "/v1/session", None).await;
        assert_eq!(
            (r.status, r.error().0.as_str()),
            (405, "METHOD_NOT_ALLOWED"),
            "{method}"
        );
    }
    assert_eq!(
        app.call("HEAD", "/v1/session", None).await.status,
        405,
        "HEAD has no body to inspect"
    );
}

#[tokio::test]
async fn http_unknown_and_dropped_routes_are_404() {
    let mut app = TestApp::new();
    app.login().await;
    app.play_ok("session/unknown-route").await;
    // Dropped in the local port (spec 8.1 items 9 and 10).
    for path in [
        "/v1/device/projects",
        "/v1/oauth/grants",
        "/v1/auth/config",
        "/v1/projects",
        "/v1/workspaces",
    ] {
        let r = app.get(path).await;
        assert_eq!(
            (r.status, r.error()),
            (404, ("NOT_FOUND".into(), "no such route".into())),
            "{path}"
        );
    }
    for path in [
        "/v1/dev/session",
        "/v1/auth/session",
        "/v1/operations",
        "/v1/device/code",
    ] {
        let r = app.post(path, json!({})).await;
        assert_eq!(r.status, 404, "{path}");
    }
    // Unknown routes are 404 even with no session at all.
    let mut bare = TestApp::new();
    assert_eq!(bare.post("/v1/dev/session", json!({})).await.status, 404);
}

#[tokio::test]
async fn http_members_list_is_spec_defined() {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Members").await;
    let r = app.get(&format!("/v1/projects/{p}/members")).await;
    assert_eq!(r.status, 200);
    assert_eq!(
        r.json(),
        json!({
            "your_role": "owner",
            "members": [{"user_id": app.user, "role": "owner", "email": null, "display_name": "You"}],
            "invitations": []
        })
    );
    let unknown = app
        .get(&format!(
            "/v1/projects/{}/members",
            cboard_core::ids::Id::new_v7()
        ))
        .await;
    assert_eq!(unknown.status, 404);
    assert_eq!(app.get("/v1/projects/zzz/members").await.status, 400);
    // Invite, role and remove routes are not mounted.
    for path in [
        "invitations",
        "members/x/role",
        "members/x/remove",
        "tokens",
    ] {
        let r = app
            .post(&format!("/v1/projects/{p}/{path}"), json!({}))
            .await;
        assert_eq!(r.status, 404, "{path}");
    }
    assert_eq!(
        app.get(&format!("/v1/projects/{p}/tokens")).await.status,
        404
    );
}

#[tokio::test]
async fn http_session_active_project_roundtrip_and_cleanup() {
    let mut app = TestApp::new();
    app.login().await;
    let p1 = app.project("Active One").await;
    let p2 = app.project("Active Two").await;

    let initial = app.get("/v1/session/active-project").await;
    assert_eq!(
        (initial.status, initial.json()),
        (200, json!({"project_id": null}))
    );

    // Uppercase UUID normalizes to lowercase.
    let upper = p1.to_ascii_uppercase();
    let set = app
        .post("/v1/session/active-project", json!({"project_id": upper}))
        .await;
    assert_eq!((set.status, set.json()), (200, json!({"project_id": p1})));
    assert_eq!(
        app.get("/v1/session/active-project").await.json(),
        json!({"project_id": p1})
    );

    // Invalid UUID and unknown project fail cleanly without changing active project.
    assert_eq!(
        app.post(
            "/v1/session/active-project",
            json!({"project_id": "not-a-uuid"})
        )
        .await
        .status,
        400
    );
    assert_eq!(
        app.post(
            "/v1/session/active-project",
            json!({"project_id": cboard_core::ids::Id::new_v7().to_string()})
        )
        .await
        .status,
        404
    );
    assert_eq!(
        app.get("/v1/session/active-project").await.json(),
        json!({"project_id": p1})
    );

    // Archived projects can be opened/selected as active.
    assert_eq!(
        app.post(&format!("/v1/projects/{p2}/archive"), json!({}))
            .await
            .status,
        200
    );
    let archived = app
        .post("/v1/session/active-project", json!({"project_id": p2}))
        .await;
    assert_eq!(
        (archived.status, archived.json()),
        (200, json!({"project_id": p2}))
    );

    // Deleting the active project clears active_project_id automatically.
    let del = app
        .send(app.request(
            "DELETE",
            &format!("/v1/projects/{p2}"),
            Some(&json!({"confirmName": "Active Two"})),
        ))
        .await;
    assert_eq!(del.status, 200);
    assert_eq!(
        app.get("/v1/session/active-project").await.json(),
        json!({"project_id": null})
    );

    // Explicit clear with null works.
    app.post("/v1/session/active-project", json!({"project_id": p1}))
        .await;
    let cleared = app
        .post("/v1/session/active-project", json!({"project_id": null}))
        .await;
    assert_eq!(
        (cleared.status, cleared.json()),
        (200, json!({"project_id": null}))
    );
}

#[tokio::test]
async fn http_dns_rebinding_guard_blocks_foreign_host_and_origin_on_all_routes() {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Guard Test").await;

    let paths = [
        "/healthz".to_owned(),
        "/".to_owned(),
        "/v1/session".to_owned(),
        "/v1/session/active-project".to_owned(),
        format!("/v1/projects/{p}/sync"),
        format!("/v1/projects/{p}/scene"),
    ];

    for path in &paths {
        // Foreign Host must be refused with 403 and never mint a session cookie.
        let req = Request::builder()
            .method("GET")
            .uri(path.as_str())
            .header(axum::http::header::HOST, "attacker.example:5393")
            .body(Body::empty())
            .unwrap();
        let r = app.send(req).await;
        assert_eq!(r.status, 403, "foreign host on {path}");
        assert!(
            r.set_cookies().is_empty(),
            "refused foreign host on {path} must not mint a cookie"
        );

        // Missing Host must be refused with 403.
        let req = Request::builder()
            .method("GET")
            .uri(path.as_str())
            .body(Body::empty())
            .unwrap();
        let r = app.send(req).await;
        assert_eq!(r.status, 403, "missing host on {path}");
        assert!(r.set_cookies().is_empty());

        // Duplicate Host headers must be refused with 403.
        let req = Request::builder()
            .method("GET")
            .uri(path.as_str())
            .header(axum::http::header::HOST, HOST)
            .header(axum::http::header::HOST, "attacker.example:5393")
            .body(Body::empty())
            .unwrap();
        let r = app.send(req).await;
        assert_eq!(r.status, 403, "duplicate host on {path}");
        assert!(r.set_cookies().is_empty());

        // Foreign Origin with loopback Host must be refused with 403.
        let req = Request::builder()
            .method("GET")
            .uri(path.as_str())
            .header(axum::http::header::HOST, HOST)
            .header(axum::http::header::ORIGIN, "http://attacker.example")
            .body(Body::empty())
            .unwrap();
        let r = app.send(req).await;
        assert_eq!(r.status, 403, "foreign origin on {path}");
        assert!(r.set_cookies().is_empty());
    }

    // Valid loopback Host values still work on session and sync routes.
    for valid_host in ["127.0.0.1:5393", "localhost:5393", "[::1]:5393"] {
        let req = Request::builder()
            .method("GET")
            .uri("/v1/session")
            .header(axum::http::header::HOST, valid_host)
            .body(Body::empty())
            .unwrap();
        let r = app.send(req).await;
        assert_eq!(r.status, 200, "valid host {valid_host} on /v1/session");
    }
}
