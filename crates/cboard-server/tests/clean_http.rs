//! `GET /v1/graph/projects/{id}/clean`: what `cboard clean` lists (#463).

mod common;
use common::world::*;
use serde_json::{json, Value};

async fn seeded() -> World {
    let mut w = World::new().await;
    let path = format!("/v1/graph/projects/{}/contributions", w.p);
    let rw = w.rw.clone();
    let body = json!({"contributionId": "c1", "nodes": [
        {"type": "decision", "title": "Keep one client", "provenance": source()},
        {"type": "task", "title": "Build the panel", "provenance": source()},
    ]});
    let r = graph_post(&mut w.app, &path, &rw, &body).await.json();
    assert_eq!(r["status"], "applied", "{r}");
    w
}

async fn clean(w: &mut World, query: &str) -> (u16, Value) {
    let path = format!("/v1/graph/projects/{}/clean{query}", w.p);
    let r = w.app.get(&path).await;
    (r.status, r.json())
}

#[tokio::test]
async fn counts_every_check() {
    let mut w = seeded().await;
    let (status, out) = clean(&mut w, "").await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(out["revision"], 1);
    for name in cboard_storage::graph::clean::CHECKS {
        assert!(out["checks"][name].is_u64(), "{name}: {out}");
    }
    assert_eq!(out["checks"]["orphans"], 2);
}

#[tokio::test]
async fn pages_one_check_and_refuses_bad_queries() {
    let mut w = seeded().await;
    let (status, first) = clean(&mut w, "?check=orphans&limit=1").await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(
        (&first["check"], &first["count"]),
        (&json!("orphans"), &json!(2))
    );
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let cursor = first["nextCursor"].as_str().unwrap();
    let (_, second) = clean(&mut w, &format!("?check=orphans&limit=1&cursor={cursor}")).await;
    assert_ne!(second["items"][0]["id"], first["items"][0]["id"]);
    assert!(second.get("nextCursor").is_none());

    for bad in [
        "?check=nope",
        "?check=",
        "?check=orphans&limit=x",
        "?check=orphans&limit=0",
        "?check=orphans&cursor=x",
    ] {
        let (status, out) = clean(&mut w, bad).await;
        assert_eq!(status, 400, "{bad}: {out}");
    }
}

#[tokio::test]
async fn a_private_project_is_not_listed_without_session_or_token() {
    let mut w = seeded().await;
    let base = format!("/v1/graph/projects/{}", w.p);
    let mut answers = Vec::new();
    for read in ["changes", "clean", "clean?check=orphans"] {
        let path = format!("{base}/{read}");
        let r = graph_send(&mut w.app, "GET", &path, None, None, vec![], false).await;
        assert_ne!(r.status, 200, "{read}");
        answers.push((r.status, r.json()));
    }
    assert_eq!(answers[1], answers[0]);
    assert_eq!(answers[2], answers[0]);
}

#[tokio::test]
async fn a_cursor_from_before_a_change_is_a_409() {
    let mut w = seeded().await;
    let (_, first) = clean(&mut w, "?check=orphans&limit=1").await;
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    let path = format!("/v1/graph/projects/{}/contributions", w.p);
    let rw = w.rw.clone();
    let body = json!({"contributionId": "c2", "nodes": [
        {"type": "task", "title": "Draw the map", "provenance": source()},
    ]});
    let r = graph_post(&mut w.app, &path, &rw, &body).await.json();
    assert_eq!(r["status"], "applied", "{r}");
    let (status, out) = clean(&mut w, &format!("?check=orphans&limit=1&cursor={cursor}")).await;
    assert_eq!(status, 409, "{out}");
    assert_eq!(out["error"]["code"], "stale_cursor", "{out}");
}
