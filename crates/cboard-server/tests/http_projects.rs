//! Project create, settings, lifecycle, account and the node publish gate.

mod common;
use cboard_core::{
    ids::Id,
    seams::{Clock, SystemIdGen},
};
use cboard_storage::graph::contributions::{submit_contribution, Contributor};
use common::*;
use serde_json::json;

fn count(app: &TestApp, sql: &str, id: &str) -> i64 {
    app.db.writer().query_row(sql, [id], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn http_projects_create_validates_and_lists() {
    let mut app = TestApp::new();
    app.login().await;
    app.play_ok("projects/create-invalid-title").await;
    app.play_ok("projects/create-invalid-visibility").await;
    let r = app.play_ok("projects/create").await;
    let id = r.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json()["title"], "Golden capture", "title is trimmed");
    app.bind("created-project", &id);
    // Two default boards (spec 8.1; fixtures boards/list).
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM whiteboards WHERE project_id=?1",
            &id
        ),
        2
    );
    assert_eq!(
        count(&app, "SELECT count(*) FROM whiteboards WHERE project_id=?1 AND name IN ('Human board','AI board')", &id),
        2
    );
    let public_default = app.play_ok("projects/create-public-default").await;
    assert_eq!(public_default.json()["visibility"], "private");
    // The list of the session principal: owner_id equals the session principal_id.
    let list = app.get("/v1/graph/projects").await;
    let body = list.json();
    let session = app.get("/v1/session").await.json();
    let mine = body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id.as_str())
        .unwrap();
    assert_eq!(mine["owner_id"], session["principal_id"]);
    assert_eq!(mine["archived"], false);
    assert_eq!(mine["readContext"], true);
    assert_eq!(body["projects"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn http_projects_visibility_defaults_and_title_limits() {
    let mut app = TestApp::new();
    app.login().await;
    // null visibility means the default; a non-string is refused; 200 characters is the limit.
    let r = app
        .post("/v1/projects", json!({"title": "n", "visibility": null}))
        .await;
    assert_eq!(
        (r.status, r.json()["visibility"].as_str()),
        (201, Some("private"))
    );
    let r = app
        .post("/v1/projects", json!({"title": "n", "visibility": 3}))
        .await;
    assert_eq!(r.status, 400);
    let r = app
        .post("/v1/projects", json!({"title": "a".repeat(201)}))
        .await;
    assert_eq!(r.error().1, "title must be 1 to 200 characters");
    let r = app
        .post("/v1/projects", json!({"title": "a".repeat(200)}))
        .await;
    assert_eq!(r.status, 201);
    let r = app.post("/v1/projects", json!([1, 2])).await;
    assert_eq!(
        r.error().1,
        "title must be 1 to 200 characters",
        "a non-object body is an empty object"
    );
}

#[tokio::test]
async fn http_projects_rename_and_visibility() {
    let mut app = TestApp::new();
    app.login().await;
    let id = app.project("Settings").await;
    app.bind("created-project", &id);
    let r = app.play_ok("projects/rename").await;
    assert_eq!(
        app.get("/v1/graph/projects").await.json()["projects"][0]["title"],
        r.json()["title"]
    );
    app.play_ok("projects/rename-invalid").await;
    app.play_ok("projects/rename-not-found").await;
    app.play_ok("projects/rename-bad-uuid").await;
    let r = app.play_ok("projects/visibility-public").await;
    assert_eq!(r.json()["visibility"], "public");
    app.play_ok("projects/visibility-private").await;
    app.play_ok("projects/visibility-invalid").await;
    // The rename left a lifecycle tombstone.
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM project_lifecycle_events WHERE project_id=?1 AND action='rename'",
            &id
        ),
        1
    );
}

#[tokio::test]
async fn http_account_display_name() {
    let mut app = TestApp::new();
    app.login().await;
    let r = app.play_ok("projects/display-name").await;
    let name = r.json()["display_name"].as_str().unwrap().to_owned();
    app.play_ok("projects/display-name-invalid").await;
    let session = app.play_ok("projects/session-after-display-name").await;
    assert_eq!(session.json()["display_name"], name.as_str());
}

#[tokio::test]
async fn http_projects_archive_restore_and_the_guard() {
    let mut app = TestApp::new();
    app.login().await;
    let id = app.project("Throwaway").await;
    app.bind("throwaway-project", &id);
    app.play_ok("projects/delete-not-archived").await;
    app.play_ok("projects/archive").await;
    let list = app.play_ok("projects/list-archived").await.json();
    assert_eq!(list["projects"][0]["archived"], true);
    app.play_ok("projects/rename-archived").await;
    app.play_ok("projects/visibility-archived").await;
    app.play_ok("projects/restore").await;
    let r = app
        .post(&format!("/v1/projects/{id}/restore"), json!({}))
        .await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (409, "CONFLICT"),
        "restoring a live project"
    );
    app.play_ok("projects/archive-again").await;
    let r = app
        .post(&format!("/v1/projects/{id}/archive"), json!({}))
        .await;
    assert_eq!(
        (r.status, r.error().0.as_str()),
        (409, "CONFLICT"),
        "archiving twice"
    );
    // Unknown project and bad id.
    let r = app
        .post(&format!("/v1/projects/{}/archive", Id::new_v7()), json!({}))
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (403, "FORBIDDEN"));
    assert_eq!(
        app.post("/v1/projects/nope/archive", json!({}))
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn http_projects_delete_needs_an_archived_project_and_its_name() {
    let mut app = TestApp::new();
    app.login().await;
    let r = app.play_ok("projects/create-for-delete").await;
    let id = r.json()["id"].as_str().unwrap().to_owned();
    app.bind("delete-project", &id);
    // Children exist: boards, a token, a journal entry.
    let who = cboard_storage::access::Principal::Human {
        id: app.user.clone(),
    };
    cboard_storage::journal::create(
        &app.db,
        &cboard_core::seams::SystemIdGen,
        app.clock.now(),
        &who,
        &id,
        &json!({"kind": "note", "title": "n"}),
    )
    .unwrap();
    cboard_storage::tokens::issue(
        &app.db,
        &cboard_core::seams::SystemIdGen,
        app.clock.now(),
        &app.user,
        &id,
        "t",
        &["graph:read".to_owned()],
        30,
    )
    .unwrap();
    app.play_ok("projects/archive-for-delete").await;
    app.play_ok("projects/delete-wrong-name").await;
    app.play_ok("projects/delete-bad-body").await;
    app.play_ok("projects/delete-content-type").await;
    assert_eq!(
        count(&app, "SELECT count(*) FROM projects WHERE id=?1", &id),
        1
    );
    app.play_ok("projects/delete").await;
    for table in ["projects", "whiteboards", "journal_entries", "agent_grants"] {
        let col = if table == "projects" {
            "id"
        } else {
            "project_id"
        };
        assert_eq!(
            count(
                &app,
                &format!("SELECT count(*) FROM {table} WHERE {col}=?1"),
                &id
            ),
            0,
            "{table}"
        );
    }
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM project_lifecycle_events WHERE project_id=?1 AND action='delete'",
            &id
        ),
        1
    );
    let list = app.play_ok("projects/list-after-delete").await.json();
    assert!(list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["id"] != id.as_str()));
    // A second delete finds nothing and says so without revealing more.
    let r = app
        .play_at("projects/delete", &format!("/v1/projects/{id}"))
        .await;
    assert_eq!(r.status, 403);
}

#[tokio::test]
async fn http_projects_over_the_owner_limit_is_409() {
    let mut app = TestApp::new();
    app.login().await;
    for i in 0..50 {
        app.project(&format!("p{i}")).await;
    }
    app.play_ok("projects/create-over-limit").await;
}

#[tokio::test]
async fn http_node_visibility_is_the_publish_gate() {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Publish").await;
    app.bind("created-project", &p);
    let scopes = vec!["graph:contribute".to_owned(), "graph:context".to_owned()];
    let who = Contributor {
        project_id: &p,
        actor_id: &app.user,
        scopes: &scopes,
        can_publish: true,
    };
    let receipt = submit_contribution(
        &app.db,
        cboard_core::seams::Clock::now(&*app.clock),
        &SystemIdGen,
        &who,
        &json!({"contributionId": "c1", "nodes": [{
            "type": "claim", "title": "A public claim", "body": "",
            "provenance": [{"kind": "url", "ref": "https://example.org/x"}]
        }]}),
    )
    .unwrap();
    assert_eq!(receipt["status"], "applied", "{receipt}");
    let node = receipt["nodeIds"][0].as_str().unwrap().to_owned();
    app.bind("uuid#17", &node);
    let r = app.play_ok("node-visibility-publish").await;
    assert_eq!(r.json(), json!({"id": node, "public": true}));
    app.play_ok("node-visibility-publish").await; // idempotent
    app.play_ok("node-visibility-unpublish").await;
    app.play_ok("node-visibility-invalid").await;
    app.play_ok("node-visibility-missing-node").await;
    // Archived: refused with the guard's code.
    app.post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    let r = app
        .play_at(
            "node-visibility-publish",
            &format!("/v1/projects/{p}/nodes/{node}/visibility"),
        )
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (409, "PROJECT_ARCHIVED"));
    // A body that is not an object, and a method the route does not take.
    let r = app
        .call(
            "PUT",
            &format!("/v1/projects/{p}/nodes/{node}/visibility"),
            Some(json!([1])),
        )
        .await;
    assert_eq!(r.error().1, "body must be a JSON object");
    let r = app
        .call(
            "PUT",
            &format!("/v1/projects/{p}/nodes/{node}"),
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, 405);
}
