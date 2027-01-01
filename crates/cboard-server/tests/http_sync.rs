//! HTTP route tests for `/v1/projects/:id/sync`, `/v1/projects/:id/sync/share`, `/v1/sync/join`.

mod common;

use cboard_relay::{build_router, serve, RelayConfig};
use common::TestApp;
use serde_json::json;
use tokio::sync::oneshot;

#[tokio::test]
async fn http_sync_status_share_join_and_error_mapping() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let relay_app = build_router(RelayConfig {
        db_path: tmp.path().join("relay.db"),
        admin_key: None,
    })
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("http://{}", listener.local_addr().unwrap());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, relay_app, async move {
            let _ = stop_rx.await;
        })
        .await;
    });

    let mut app_a = TestApp::new();
    app_a.login().await;
    let project_id = app_a.project("Sync HTTP Test").await;

    // 1. Unknown project -> 404 on status and share
    let missing = "019a4000-0000-7000-8000-000000000999";
    let r = app_a.get(&format!("/v1/projects/{missing}/sync")).await;
    assert_eq!(r.status, 404);
    let r = app_a
        .post(
            &format!("/v1/projects/{missing}/sync/share"),
            json!({ "relay_url": relay_url }),
        )
        .await;
    assert_eq!(r.status, 404);

    // 2. Unshared project -> 200 { synced: false }
    let r = app_a.get(&format!("/v1/projects/{project_id}/sync")).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["synced"], false);

    // 3. Invalid invite URI -> 400
    let r = app_a
        .post("/v1/sync/join", json!({ "invite_uri": "not-an-invite" }))
        .await;
    assert_eq!(r.status, 400);

    // 4. Share -> 200 with invite_uri, then status -> { synced: true }
    let r = app_a
        .post(
            &format!("/v1/projects/{project_id}/sync/share"),
            json!({ "relay_url": relay_url }),
        )
        .await;
    assert_eq!(r.status, 200);
    let body = r.json();
    let invite_uri = body["invite_uri"].as_str().unwrap().to_owned();
    assert!(invite_uri.starts_with("cboard://join?"));

    let r = app_a.get(&format!("/v1/projects/{project_id}/sync")).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["synced"], true);

    // 5. Join from a second independent TestApp -> 200 with same project_id
    let mut app_b = TestApp::new();
    app_b.login().await;
    let r = app_b
        .post("/v1/sync/join", json!({ "invite_uri": invite_uri }))
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["project_id"], project_id);

    let r = app_b.get(&format!("/v1/projects/{project_id}/sync")).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["synced"], true);

    // 6. Attempting to join an invite for a different room carrying the same project_id as an
    //    existing local project returns 409 CONFLICT.
    let regen = app_a
        .post(
            &format!("/v1/projects/{project_id}/sync/regenerate"),
            json!({}),
        )
        .await;
    assert_eq!(regen.status, 200);
    let new_invite_uri = regen.json()["invite_uri"].as_str().unwrap().to_owned();
    let r = app_b
        .post("/v1/sync/join", json!({ "invite_uri": new_invite_uri }))
        .await;
    assert_eq!(r.status, 409, "takeover join must return 409 CONFLICT");

    let _ = stop_tx.send(());
}
