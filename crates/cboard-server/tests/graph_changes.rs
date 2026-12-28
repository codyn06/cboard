//! `GET /v1/graph/projects/{id}/changes`: the recent graph changes (#433).

mod common;
use common::world::*;
use serde_json::{json, Value};

/// Applies one contribution with the read-write token and returns its receipt.
async fn apply(w: &mut World, id: &str, mut body: Value) -> Value {
    body["contributionId"] = json!(id);
    let (p, rw) = (w.p.clone(), w.rw.clone());
    let path = format!("/v1/graph/projects/{p}/contributions");
    let r = graph_post(&mut w.app, &path, &rw, &body).await.json();
    assert_eq!(r["status"], "applied", "{r}");
    r
}

fn node(ty: &str, title: &str) -> Value {
    json!({"type": ty, "title": title, "provenance": source()})
}

fn nodes(ty: &str, prefix: &str, n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| node(ty, &format!("{prefix} number {i}")))
        .collect()
}

async fn changes(w: &mut World, query: &str) -> Value {
    let p = w.p.clone();
    let r = w
        .app
        .get(&format!("/v1/graph/projects/{p}/changes{query}"))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

#[tokio::test]
async fn changes_list_newest_first_with_who_and_why() {
    let mut w = World::new().await;
    let first = apply(
        &mut w,
        "c1",
        json!({"nodes": [node("decision", "Keep one client"), node("task", "Build the panel")]}),
    )
    .await;
    let (decision, task) = (first["nodeIds"][0].clone(), first["nodeIds"][1].clone());
    apply(
        &mut w,
        "c2",
        json!({"revisions": [{"nodeId": task, "expectedRevision": 1, "status": "done",
            "reason": "Merged in the branch", "provenance": source()}]}),
    )
    .await;
    apply(
        &mut w,
        "c3",
        json!({"revisions": [{"nodeId": decision, "expectedRevision": 1, "lifecycle": "withdrawn",
            "reason": "Not needed any more", "provenance": source()}]}),
    )
    .await;
    // A later revision without a reason must not repeat the one of the revision before.
    apply(
        &mut w,
        "c4",
        json!({"revisions": [{"nodeId": task, "expectedRevision": 2, "title": "Build the changes panel",
            "provenance": source()}]}),
    )
    .await;
    // Only an edge: no node changed, so it is not listed.
    apply(
        &mut w,
        "c5",
        json!({"edges": [{"type": "mentions", "from": task, "to": decision, "provenance": source()}]}),
    )
    .await;

    let out = changes(&mut w, "").await;
    assert_eq!(out["revision"], 5);
    let items = out["items"].as_array().unwrap();
    let revisions: Vec<_> = items.iter().map(|i| i["revision"].as_i64()).collect();
    assert_eq!(revisions, [Some(4), Some(3), Some(2), Some(1)]);
    assert!(out.get("nextCursor").is_none());
    for item in items {
        assert_eq!(item["by"], "golden", "the token's label: {item}");
        assert_eq!(item["codeSync"], false);
        assert_eq!(item["more"], 0);
        assert_eq!(item["createdAt"].as_str().unwrap().len(), 24);
    }
    assert_eq!(
        items[0]["nodes"][0],
        json!({"id": task, "type": "task", "title": "Build the changes panel", "status": "done", "change": "revised"})
    );
    assert_eq!(items[1]["nodes"][0]["change"], "withdrawn");
    assert_eq!(items[1]["nodes"][0]["reason"], "Not needed any more");
    assert_eq!(items[2]["nodes"][0]["change"], "revised");
    assert_eq!(items[2]["nodes"][0]["reason"], "Merged in the branch");
    assert_eq!(items[2]["nodes"][0]["title"], "Build the panel");
    assert_eq!(items[3]["total"], 2);
    assert_eq!(items[3]["nodes"][0]["change"], "created");
}

#[tokio::test]
async fn changes_cap_nodes_fold_code_sync_and_page() {
    let mut w = World::new().await;
    apply(
        &mut w,
        "plan",
        json!({"nodes": nodes("decision", "Choice", 12)}),
    )
    .await;
    // One sync writes several contributions in a row: one line.
    apply(
        &mut w,
        "sync-1",
        json!({"nodes": nodes("module", "alpha", 9)}),
    )
    .await;
    apply(&mut w, "sync-2", json!({"nodes": nodes("file", "beta", 5)})).await;
    apply(
        &mut w,
        "note",
        json!({"nodes": [node("task", "Write the guide")]}),
    )
    .await;
    apply(
        &mut w,
        "sync-3",
        json!({"nodes": nodes("file", "gamma", 2)}),
    )
    .await;

    let out = changes(&mut w, "").await;
    let items = out["items"].as_array().unwrap();
    assert_eq!(items.len(), 4, "{out}");
    // A small sync lists its files.
    assert_eq!(
        (&items[0]["codeSync"], &items[0]["total"]),
        (&json!(true), &json!(2))
    );
    assert_eq!(items[0]["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(
        (&items[2]["codeSync"], &items[2]["total"]),
        (&json!(true), &json!(14))
    );
    assert_eq!(items[2]["revision"], 3);
    assert_eq!(items[2]["nodes"], json!([]));
    assert_eq!(items[2]["more"], 14);
    assert_eq!(items[3]["nodes"].as_array().unwrap().len(), 8);
    assert_eq!(
        (&items[3]["total"], &items[3]["more"]),
        (&json!(12), &json!(4))
    );

    let mut seen = Vec::new();
    let mut query = "?limit=1".to_owned();
    loop {
        let page = changes(&mut w, &query).await;
        assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");
        seen.push(page["items"][0].clone());
        let Some(next) = page["nextCursor"].as_str() else {
            break;
        };
        query = format!("?limit=1&cursor={next}");
    }
    assert_eq!(&seen, items);

    let p = w.p.clone();
    for bad in ["limit=0", "limit=51", "limit=x", "cursor=x", "cursor=0"] {
        let r = w
            .app
            .get(&format!("/v1/graph/projects/{p}/changes?{bad}"))
            .await;
        assert_eq!(r.status, 400, "{bad}");
    }
}

#[tokio::test]
async fn changes_show_a_public_reader_only_public_nodes_and_no_names() {
    let mut w = World::new().await;
    let public = w.public.clone();
    let token = w.pubtok.clone();
    let mut shown = node("decision", "Shown to everyone");
    shown["public"] = json!(true);
    let path = format!("/v1/graph/projects/{public}/contributions");
    let body = json!({"contributionId": "p1", "nodes": [shown, node("task", "Members only")]});
    let r = graph_post(&mut w.app, &path, &token, &body).await.json();
    assert_eq!(r["status"], "applied", "{r}");

    let path = format!("/v1/graph/projects/{public}/changes");
    let r = graph_send(&mut w.app, "GET", &path, None, None, vec![], false).await;
    let out = r.json();
    assert_eq!(out["items"][0]["total"], 1, "{out}");
    assert_eq!(out["items"][0]["nodes"][0]["title"], "Shown to everyone");
    assert!(out["items"][0].get("by").is_none());

    let private = format!("/v1/graph/projects/{}/changes", w.p);
    let r = graph_send(&mut w.app, "GET", &private, None, None, vec![], false).await;
    assert_ne!(r.status, 200);
}

#[tokio::test]
async fn changes_tell_a_public_reader_nothing_of_what_was_or_is_hidden() {
    let mut w = World::new().await;
    let (public, token) = (w.public.clone(), w.pubtok.clone());
    let path = format!("/v1/graph/projects/{public}/contributions");
    let mut apply = async |id: &str, mut body: Value| {
        body["contributionId"] = json!(id);
        let r = graph_post(&mut w.app, &path, &token, &body).await.json();
        assert_eq!(r["status"], "applied", "{r}");
        r["nodeIds"][0].clone()
    };
    let revise = |id: &Value, revision: i64, mut change: Value| {
        change["nodeId"] = id.clone();
        change["expectedRevision"] = json!(revision);
        change["provenance"] = source();
        json!({"revisions": [change]})
    };
    let mut open = node("decision", "Always public");
    open["public"] = json!(true);
    apply("p1", json!({"nodes": [open]})).await;
    let late = apply("p2", json!({"nodes": [node("decision", "Secret draft")]})).await;
    apply(
        "p3",
        revise(&late, 1, json!({"title": "Fit to print", "public": true})),
    )
    .await;
    let mut gone = node("task", "Taken back");
    gone["public"] = json!(true);
    let gone = apply("p4", json!({"nodes": [gone]})).await;
    apply(
        "p5",
        revise(
            &gone,
            1,
            json!({"lifecycle": "withdrawn", "reason": "Wrong"}),
        ),
    )
    .await;
    apply("p6", json!({"nodes": [node("task", "Members only")]})).await;

    let mut titles = Vec::new();
    let mut cursor = String::new();
    loop {
        let path = format!("/v1/graph/projects/{public}/changes?limit=1{cursor}");
        let r = graph_send(&mut w.app, "GET", &path, None, None, vec![], false).await;
        let page = r.json();
        for item in page["items"].as_array().unwrap() {
            assert_eq!((&item["total"], &item["more"]), (&json!(1), &json!(0)));
            titles.push(item["nodes"][0]["title"].as_str().unwrap().to_owned());
        }
        let Some(next) = page["nextCursor"].as_str() else {
            break;
        };
        cursor = format!("&cursor={next}");
    }
    assert_eq!(titles, ["Fit to print", "Always public"]);
}
