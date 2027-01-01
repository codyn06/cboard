//! Contract tests for:
//! - `GET /v1/graph/projects` default 6-key JSON preservation and `?include_metrics=true`
//!   (including `Principal::Anonymous` scoping).
//! - `POST /v1/projects/:id/sync/share` (`synced: true` + `updated_at`).
//! - `DELETE /v1/projects/:id/sync` (404 unknown, idempotent unshared, shared revoke + relay delete).
//! - `POST /v1/projects/:id/sync/regenerate` (404 unknown, 400 unshared without relay_url,
//!   room rotation with existing relay_url fallback, explicit relay_url override, failure preserves room).

mod common;

use cboard_core::{
    ids::Id,
    seams::{Clock, SystemIdGen},
};
use cboard_relay::{build_router, serve, RelayConfig};
use cboard_storage::graph::contributions::{submit_contribution, Contributor};
use common::TestApp;
use serde_json::json;
use std::path::PathBuf;
use tokio::sync::oneshot;

async fn start_relay(db_path: PathBuf, admin_key: Option<String>) -> (String, oneshot::Sender<()>) {
    let app = build_router(RelayConfig { db_path, admin_key }).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, app, async move {
            let _ = rx.await;
        })
        .await;
    });
    (url, tx)
}

fn relay_room_exists(db_path: &PathBuf, room_id: &str) -> bool {
    rusqlite::Connection::open(db_path)
        .unwrap()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM rooms WHERE room_id = ?1)",
            [room_id],
            |r| r.get(0),
        )
        .unwrap()
}

#[allow(clippy::too_many_arguments)]
fn insert_scene_node(
    app: &TestApp,
    project_id: &str,
    node_id: &str,
    parent_id: Option<&str>,
    kind: &str,
    pos: i64,
    depth: i64,
    meta: &str,
    valid: i64,
) {
    app.db
        .write(|conn| {
            conn.execute(
                "INSERT INTO scene_nodes
                   (project_id, node_id, parent_id, kind, position, depth, title, text, meta, valid)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', ?8, ?9)",
                rusqlite::params![
                    project_id, node_id, parent_id, kind, pos, depth, node_id, meta, valid
                ],
            )?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
}

#[tokio::test]
async fn graph_projects_default_shape_and_include_metrics_with_anonymous_scoping() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let relay_db = tmp.path().join("relay.db");
    let (relay_url, stop_relay) = start_relay(relay_db, None).await;

    let mut app = TestApp::new();
    app.login().await;

    // 1. Fresh project: default 6-key JSON shape stays exact; include_metrics returns non-null updated_at.
    let fresh_id = app.project("Fresh Project").await;
    let default_resp = app.get("/v1/graph/projects").await;
    assert_eq!(default_resp.status, 200);
    let fresh_default = default_resp.json()["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == fresh_id.as_str())
        .unwrap()
        .clone();
    let mut keys: Vec<String> = fresh_default.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "archived",
            "id",
            "owner_id",
            "readContext",
            "title",
            "visibility"
        ],
        "default GET /v1/graph/projects must keep exact 6-key shape"
    );

    let metrics_resp = app.get("/v1/graph/projects?include_metrics=true").await;
    assert_eq!(metrics_resp.status, 200);
    let fresh_metrics = metrics_resp.json()["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == fresh_id.as_str())
        .unwrap()
        .clone();
    assert!(
        fresh_metrics["updated_at"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "fresh project updated_at must be non-null via whiteboards.created_at: {fresh_metrics}"
    );
    assert_eq!(fresh_metrics["page_count"], 0);
    assert_eq!(fresh_metrics["note_count"], 0);
    assert_eq!(fresh_metrics["graph_node_count"], 0);
    assert_eq!(fresh_metrics["synced"], false);

    // 2. Populate counts matching exact SQL predicates:
    //    - 2 valid top-level SpatialCanvas pages (exclude legacy_id, child, invalid)
    //    - 2 valid top-level NotebookDoc notes (exclude child, invalid)
    //    - 2 active head graph nodes (exclude superseded revision & non-active node)
    let pub_id = app
        .post(
            "/v1/projects",
            json!({ "title": "Public Metrics", "visibility": "public" }),
        )
        .await
        .json()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    insert_scene_node(
        &app,
        &pub_id,
        "page-1",
        None,
        "SpatialCanvas",
        0,
        0,
        "{}",
        1,
    );
    insert_scene_node(
        &app,
        &pub_id,
        "page-2",
        None,
        "SpatialCanvas",
        1,
        0,
        "{}",
        1,
    );
    insert_scene_node(
        &app,
        &pub_id,
        "page-legacy",
        None,
        "SpatialCanvas",
        2,
        0,
        r#"{"legacy_id":"leg-1"}"#,
        1,
    );
    insert_scene_node(
        &app,
        &pub_id,
        "page-invalid",
        None,
        "SpatialCanvas",
        3,
        0,
        "{}",
        0,
    );
    insert_scene_node(&app, &pub_id, "note-1", None, "NotebookDoc", 0, 0, "{}", 1);
    insert_scene_node(&app, &pub_id, "note-2", None, "NotebookDoc", 1, 0, "{}", 1);
    insert_scene_node(
        &app,
        &pub_id,
        "page-under-note",
        Some("note-1"),
        "SpatialCanvas",
        0,
        1,
        "{}",
        1,
    );
    insert_scene_node(
        &app,
        &pub_id,
        "note-child",
        Some("note-1"),
        "NotebookDoc",
        1,
        1,
        "{}",
        1,
    );
    insert_scene_node(
        &app,
        &pub_id,
        "note-invalid",
        None,
        "NotebookDoc",
        2,
        0,
        "{}",
        0,
    );

    let agent_id = Id::new_v7().to_string();
    let scopes = vec!["graph:read".to_owned(), "graph:contribute".to_owned()];
    let who = Contributor {
        project_id: &pub_id,
        actor_id: &agent_id,
        scopes: &scopes,
        can_publish: true,
    };
    let receipt = submit_contribution(
        &app.db,
        app.clock.now(),
        &SystemIdGen,
        &who,
        &json!({
            "contributionId": "metrics-seed-1",
            "nodes": [
                {
                    "ref": "n1",
                    "type": "claim",
                    "title": "Active 1",
                    "body": "Body",
                    "status": "proposed",
                    "derivation": "extracted",
                    "provenance": [{ "kind": "url", "ref": "https://example.com/1" }]
                },
                {
                    "ref": "n2",
                    "type": "claim",
                    "title": "Active 2",
                    "body": "Body",
                    "status": "proposed",
                    "derivation": "extracted",
                    "provenance": [{ "kind": "url", "ref": "https://example.com/2" }]
                },
                {
                    "ref": "n3",
                    "type": "claim",
                    "title": "To Be Superseded",
                    "body": "Body",
                    "status": "proposed",
                    "derivation": "extracted",
                    "provenance": [{ "kind": "url", "ref": "https://example.com/3" }]
                }
            ]
        }),
    )
    .unwrap();
    assert_eq!(receipt["status"], "applied");
    let n1_id = receipt["nodeIds"][0].as_str().unwrap().to_owned();
    let n3_id = receipt["nodeIds"][2].as_str().unwrap().to_owned();

    // Revise n1 (adds revision 2 head; must still count as 1 active head) and supersede n3.
    let rev_receipt = submit_contribution(
        &app.db,
        app.clock.now(),
        &SystemIdGen,
        &who,
        &json!({
            "contributionId": "metrics-seed-2",
            "revisions": [
                {
                    "nodeId": n1_id,
                    "expectedRevision": 1,
                    "title": "Active 1 revised",
                    "provenance": [{ "kind": "url", "ref": "https://example.com/1b" }]
                },
                {
                    "nodeId": n3_id,
                    "expectedRevision": 1,
                    "lifecycle": "superseded",
                    "provenance": [{ "kind": "url", "ref": "https://example.com/3b" }]
                }
            ]
        }),
    )
    .unwrap();
    assert_eq!(rev_receipt["status"], "applied", "{rev_receipt}");

    // Share public project so `synced == true`, and set sentinel timestamps on sync & lifecycle.
    let share_res = app
        .post(
            &format!("/v1/projects/{pub_id}/sync/share"),
            json!({ "relay_url": relay_url }),
        )
        .await;
    assert_eq!(share_res.status, 200);
    let share_body = share_res.json();
    assert_eq!(share_body["synced"], true);
    assert!(share_body["updated_at"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    let lifecycle_sentinel = "2098-05-01T00:00:00.000Z";
    let sync_sentinel = "2099-06-01T00:00:00.000Z";
    app.db
        .write(|conn| {
            conn.execute(
                "INSERT INTO project_lifecycle_events
                   (id, project_id, project_name, action, actor_id, at)
                 VALUES (?1, ?2, 'Public Metrics', 'rename', ?3, ?4)",
                rusqlite::params![
                    Id::new_v7().to_string(),
                    &pub_id,
                    &app.user,
                    lifecycle_sentinel
                ],
            )?;
            conn.execute(
                "UPDATE project_sync_rooms SET updated_at = ?2 WHERE project_id = ?1",
                rusqlite::params![&pub_id, sync_sentinel],
            )?;
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();

    // Authenticated human caller sees all 5 metrics + latest sync sentinel.
    let auth_metrics = app
        .get("/v1/graph/projects?include_metrics=true")
        .await
        .json()["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == pub_id.as_str())
        .unwrap()
        .clone();
    assert_eq!(auth_metrics["page_count"], 2);
    assert_eq!(auth_metrics["note_count"], 2);
    assert_eq!(auth_metrics["graph_node_count"], 2);
    assert_eq!(auth_metrics["synced"], true);
    assert_eq!(auth_metrics["updated_at"], sync_sentinel);

    // Anonymous caller MUST NOT receive `synced`, unpublished graph nodes, or internal/private timestamps.
    app.cookie = None;
    let anon_resp = app.get("/v1/graph/projects?include_metrics=true").await;
    assert_eq!(anon_resp.status, 200);
    let anon_projects = anon_resp.json()["projects"].as_array().unwrap().clone();
    assert_eq!(anon_projects.len(), 1, "anonymous sees only public project");
    let anon_pub = &anon_projects[0];
    assert_eq!(anon_pub["id"], pub_id.as_str());
    assert_eq!(
        anon_pub["graph_node_count"], 0,
        "anonymous caller must not count unpublished graph nodes: {anon_pub}"
    );
    assert!(
        anon_pub["updated_at"].is_null(),
        "anonymous caller with 0 public nodes must have null updated_at (no private/AI table leaks): {anon_pub}"
    );
    assert!(
        anon_pub.get("page_count").is_none(),
        "anonymous caller must not receive page_count: {anon_pub}"
    );
    assert!(
        anon_pub.get("note_count").is_none(),
        "anonymous caller must not receive note_count: {anon_pub}"
    );
    assert!(
        anon_pub.get("synced").is_none(),
        "anonymous caller must not receive synced: {anon_pub}"
    );

    // Mark n1 public -> anonymous caller sees graph_node_count == 1 and n1's created_at (still not sentinels).
    // Clear cookie again because the prior anonymous GET minted a fresh session cookie in TestApp.
    cboard_storage::graph::visibility::set_node_public(
        &app.db,
        app.clock.now(),
        &pub_id,
        &n1_id,
        true,
        &app.user,
    )
    .unwrap();
    app.cookie = None;
    let anon_after_list = app
        .get("/v1/graph/projects?include_metrics=true")
        .await
        .json()["projects"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        anon_after_list.len(),
        1,
        "anonymous caller sees only public project"
    );
    let anon_pub_after = &anon_after_list[0];
    assert_eq!(anon_pub_after["id"], pub_id.as_str());
    assert_eq!(
        anon_pub_after["graph_node_count"], 1,
        "anonymous caller must count newly published node: {anon_pub_after}"
    );
    assert!(
        anon_pub_after["updated_at"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "anonymous caller must see public node created_at: {anon_pub_after}"
    );
    assert_ne!(
        anon_pub_after
            .get("updated_at")
            .and_then(serde_json::Value::as_str),
        Some(sync_sentinel),
        "anonymous caller must not receive internal sync timestamp: {anon_pub_after}"
    );
    assert_ne!(
        anon_pub_after
            .get("updated_at")
            .and_then(serde_json::Value::as_str),
        Some(lifecycle_sentinel),
        "anonymous caller must not receive internal lifecycle timestamp: {anon_pub_after}"
    );

    let _ = stop_relay.send(());
}

#[tokio::test]
async fn http_sync_share_regenerate_and_revoke_contracts() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let relay1_db = tmp.path().join("relay1.db");
    let relay2_db = tmp.path().join("relay2.db");
    let (relay1_url, stop1) = start_relay(relay1_db.clone(), Some("k1".into())).await;
    let (relay2_url, stop2) = start_relay(relay2_db.clone(), None).await;

    let mut app = TestApp::new();
    app.login().await;
    let project_id = app.project("Sync Lifecycle").await;
    let missing = "019a4000-0000-7000-8000-000000000999";

    // 1. Unknown project -> 404 on DELETE and regenerate
    let r = app
        .call("DELETE", &format!("/v1/projects/{missing}/sync"), None)
        .await;
    assert_eq!(r.status, 404);
    let r = app
        .post(
            &format!("/v1/projects/{missing}/sync/regenerate"),
            json!({ "relay_url": relay1_url, "admin_key": "k1" }),
        )
        .await;
    assert_eq!(r.status, 404);

    // 2. Unshared project: DELETE is idempotent 200; regenerate without relay_url is 400
    let r = app
        .call("DELETE", &format!("/v1/projects/{project_id}/sync"), None)
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(
        r.json(),
        json!({
            "ok": true,
            "project_id": project_id,
            "revoked": false,
            "remote_revoked": false,
            "warning": null,
        })
    );
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/regenerate"),
            json!({}),
        )
        .await;
    assert_eq!(r.status, 400);

    // Non-string, non-null JSON values for relay_url / admin_key must be rejected with 400.
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/regenerate"),
            json!({ "relay_url": 123 }),
        )
        .await;
    assert_eq!(r.status, 400);
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/regenerate"),
            json!({ "admin_key": true }),
        )
        .await;
    assert_eq!(r.status, 400);

    // Invalid relay_url (query string) must be rejected with 400 on both share and regenerate.
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/share"),
            json!({ "relay_url": "https://relay.example?x=1" }),
        )
        .await;
    assert_eq!(r.status, 400);
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/regenerate"),
            json!({ "relay_url": "https://relay.example?x=1" }),
        )
        .await;
    assert_eq!(r.status, 400);

    // 3. Share -> returns synced: true, project_id, room_id, relay_url, invite_uri, updated_at
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/share"),
            json!({ "relay_url": relay1_url, "admin_key": "k1" }),
        )
        .await;
    assert_eq!(r.status, 200);
    let s1 = r.json();
    assert_eq!(s1["synced"], true);
    assert_eq!(s1["project_id"], project_id);
    assert_eq!(s1["relay_url"], relay1_url);
    assert!(s1["updated_at"].as_str().is_some_and(|s| !s.is_empty()));
    let room1 = s1["room_id"].as_str().unwrap().to_owned();
    let invite1 = s1["invite_uri"].as_str().unwrap().to_owned();
    assert!(relay_room_exists(&relay1_db, &room1));

    // 4. Failed regenerate (bad admin_key) preserves room1 locally & remotely
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/regenerate"),
            json!({ "admin_key": "bad-key" }),
        )
        .await;
    assert!(r.status >= 400, "expected error status, got {}", r.status);
    let status_after_fail = app
        .get(&format!("/v1/projects/{project_id}/sync"))
        .await
        .json();
    assert_eq!(status_after_fail["synced"], true);
    assert_eq!(status_after_fail["room_id"], room1);
    assert!(relay_room_exists(&relay1_db, &room1));

    // 5. Regenerate omitting relay_url -> falls back to relay1_url, rotates room id, deletes room1
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/regenerate"),
            json!({ "admin_key": "k1" }),
        )
        .await;
    assert_eq!(r.status, 200);
    let s2 = r.json();
    assert_eq!(s2["synced"], true);
    assert_eq!(s2["project_id"], project_id);
    assert_eq!(s2["relay_url"], relay1_url);
    assert!(s2["updated_at"].as_str().is_some_and(|s| !s.is_empty()));
    let room2 = s2["room_id"].as_str().unwrap().to_owned();
    let invite2 = s2["invite_uri"].as_str().unwrap().to_owned();
    assert_ne!(room2, room1);
    assert_ne!(invite2, invite1);
    assert!(!relay_room_exists(&relay1_db, &room1));
    assert!(relay_room_exists(&relay1_db, &room2));

    // 6. Regenerate with explicit relay2_url switches relay and removes room2 on relay1
    let r = app
        .post(
            &format!("/v1/projects/{project_id}/sync/regenerate"),
            json!({ "relay_url": relay2_url }),
        )
        .await;
    assert_eq!(r.status, 200);
    let s3 = r.json();
    assert_eq!(s3["synced"], true);
    assert_eq!(s3["relay_url"], relay2_url);
    let room3 = s3["room_id"].as_str().unwrap().to_owned();
    assert_ne!(room3, room2);
    assert!(!relay_room_exists(&relay1_db, &room2));
    assert!(relay_room_exists(&relay2_db, &room3));

    // 7. DELETE revokes room3 remotely and clears local status; repeat is idempotent
    let r = app
        .call("DELETE", &format!("/v1/projects/{project_id}/sync"), None)
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(
        r.json(),
        json!({
            "ok": true,
            "project_id": project_id,
            "revoked": true,
            "remote_revoked": true,
            "warning": null,
        })
    );
    assert!(!relay_room_exists(&relay2_db, &room3));
    let st = app
        .get(&format!("/v1/projects/{project_id}/sync"))
        .await
        .json();
    assert_eq!(st["synced"], false);

    let r = app
        .call("DELETE", &format!("/v1/projects/{project_id}/sync"), None)
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(
        r.json(),
        json!({
            "ok": true,
            "project_id": project_id,
            "revoked": false,
            "remote_revoked": false,
            "warning": null,
        })
    );

    let _ = stop1.send(());
    let _ = stop2.send(());
}
