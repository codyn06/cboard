//! Project journals over HTTP (session only; the human journal).

mod common;
use common::*;
use serde_json::json;

async fn with_project() -> (TestApp, String) {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Journal").await;
    app.bind("created-project", &p);
    app.bind("owner", &app.user.clone());
    (app, p)
}

#[tokio::test]
async fn http_journal_create_validates() {
    let (mut app, _) = with_project().await;
    app.play_ok("journal/list-empty").await;
    let r = app.play_ok("journal/create-did").await;
    assert_eq!(r.json()["author_id"], app.user.as_str());
    app.play_ok("journal/create-invalid-kind").await;
    app.play_ok("journal/create-empty-title").await;
    app.play_ok("journal/create-too-many-tags").await;
    app.play_ok("journal/create-no-project-access").await;
    let r = app.post("/v1/projects/zzz/journal", json!({})).await;
    assert_eq!(r.error().1, "project id must be a UUID");
}

#[tokio::test]
async fn http_journal_list_orders_newest_first_and_filters() {
    let (mut app, _) = with_project().await;
    app.play_ok("journal/create-did").await;
    app.advance_secs(1);
    let plan = app.play_ok("journal/create-plan").await.json();
    app.bind("uuid#14", plan["id"].as_str().unwrap());
    let list = app.play_ok("journal/list").await.json();
    assert_eq!(list["entries"][0]["kind"], "plan");
    assert_eq!(list["next_cursor"], json!(null));
    let filtered = app.play_ok("journal/list-filtered").await.json();
    assert_eq!(filtered["entries"].as_array().unwrap().len(), 1);
    app.play_ok("journal/list-unknown-param").await;
    app.play_ok("journal/list-bad-limit").await;
    // Paging: limit 1 then the cursor.
    let p = list["entries"][0]["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = app
        .get(&format!("/v1/projects/{p}/journal?limit=1"))
        .await
        .json();
    let cursor = page["next_cursor"]
        .as_str()
        .expect("a second page exists")
        .to_owned();
    let next = app
        .get(&format!("/v1/projects/{p}/journal?limit=1&cursor={cursor}"))
        .await
        .json();
    assert_eq!(next["entries"][0]["kind"], "did");
    // limit is parsed like JavaScript Number(): "" is 0 (refused), "abc" is NaN (refused).
    for bad in ["", "abc", "0", "201"] {
        let r = app
            .get(&format!("/v1/projects/{p}/journal?limit={bad}"))
            .await;
        assert_eq!(r.error().1, "INVALID_LIMIT", "limit={bad:?}");
    }
}

#[tokio::test]
async fn http_journal_update_done_and_delete() {
    let (mut app, _) = with_project().await;
    let did = app.play_ok("journal/create-did").await.json();
    let plan = app.play_ok("journal/create-plan").await.json();
    app.bind("uuid#13", did["id"].as_str().unwrap());
    app.bind("uuid#14", plan["id"].as_str().unwrap());
    let r = app.play_ok("journal/update").await;
    assert_ne!(r.json()["title"], did["title"]);
    app.play_ok("journal/update-not-found").await;
    let on = app.play_ok("journal/done-toggle").await.json();
    assert!(on["done_at"].is_string());
    let off = app.play_ok("journal/done-set-false").await.json();
    assert_eq!(off["done_at"], json!(null));
    app.play_ok("journal/done-on-non-plan").await;
    app.play_ok("journal/delete").await;
    let after = app.play_ok("journal/list-after-delete").await.json();
    assert_eq!(after["entries"].as_array().unwrap().len(), 1);
    app.play_ok("journal/delete-again").await;
}

#[tokio::test]
async fn http_journal_done_body_rules() {
    let (mut app, p) = with_project().await;
    let plan = app.play_ok("journal/create-plan").await.json();
    let path = format!(
        "/v1/projects/{p}/journal/{}/done",
        plan["id"].as_str().unwrap()
    );
    let r = app.post(&path, json!({"done": "yes"})).await;
    assert_eq!(r.error().1, "INVALID_DONE");
    let r = app.post(&path, json!([1])).await;
    assert_eq!(r.error().1, "body must be a JSON object");
    let r = app.post(&path, json!({"done": true})).await;
    assert!(r.json()["done_at"].is_string());
    // A non-empty body needs a JSON content type; an empty one does not.
    let mut req = app.request("POST", &path, None);
    *req.body_mut() = axum::body::Body::from("x");
    let r = app.send(req).await;
    assert_eq!(r.status, 415);
    let r = app.call("POST", &path, None).await;
    assert_eq!(r.status, 200, "empty body toggles");
}

#[tokio::test]
async fn http_journal_body_must_be_an_object_and_patch_ignores_other_keys() {
    let (mut app, p) = with_project().await;
    let r = app
        .post(&format!("/v1/projects/{p}/journal"), json!("text"))
        .await;
    assert_eq!(
        r.error(),
        ("BAD_REQUEST".into(), "body must be a JSON object".into())
    );
    let e = app
        .post(
            &format!("/v1/projects/{p}/journal"),
            json!({"kind": "note", "title": "t"}),
        )
        .await
        .json();
    let path = format!("/v1/projects/{p}/journal/{}", e["id"].as_str().unwrap());
    let r = app
        .call(
            "PATCH",
            &path,
            Some(json!({"title": "u", "kind": "plan", "done_at": "x"})),
        )
        .await;
    let b = r.json();
    assert_eq!(
        (b["title"].as_str(), b["kind"].as_str()),
        (Some("u"), Some("note"))
    );
    // PATCH and DELETE exist for an entry only.
    assert_eq!(
        app.call(
            "PATCH",
            &format!("/v1/projects/{p}/journal"),
            Some(json!({}))
        )
        .await
        .status,
        405
    );
    assert_eq!(
        app.call("DELETE", &format!("/v1/projects/{p}/journal"), None)
            .await
            .status,
        405
    );
}

#[tokio::test]
async fn http_journal_entries_of_an_archived_project_are_frozen() {
    let (mut app, p) = with_project().await;
    let e = app.play_ok("journal/create-did").await.json();
    app.post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    let path = format!("/v1/projects/{p}/journal/{}", e["id"].as_str().unwrap());
    let r = app
        .call("PATCH", &path, Some(json!({"title": "late"})))
        .await;
    assert_eq!((r.status, r.error().0.as_str()), (409, "PROJECT_ARCHIVED"));
    // Reads still work.
    assert_eq!(
        app.get(&format!("/v1/projects/{p}/journal")).await.status,
        200
    );
}
