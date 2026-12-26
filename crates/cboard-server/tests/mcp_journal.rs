//! Zero-token, active-project-scoped `/mcp` journal tool tests.

mod common;
use cboard_core::seams::{Clock, SystemIdGen};
use cboard_storage::{access::Principal, journal};
use common::{mcp::*, world::*, *};
use serde_json::{json, Value};

const NOW_PLUS: &str = "2999-01-01T00:00:00Z";

/// An entry a person wrote, as older versions stored it.
fn human_entry(app: &TestApp, project: &str, input: Value) -> String {
    let who = Principal::Human {
        id: app.user.clone(),
    };
    let entry = journal::create(
        &app.db,
        &SystemIdGen,
        app.clock.now(),
        &who,
        project,
        &input,
    );
    entry.unwrap()["id"].as_str().unwrap().to_owned()
}

async fn world() -> (World, String) {
    let mut w = World::new().await;
    let p = w.p.clone();
    set_active(&mut w.app, Some(&p)).await;
    let id = human_entry(
        &w.app,
        &p,
        json!({"kind": "plan", "title": "A plan", "body_md": "- [ ] step"}),
    );
    w.app.advance_secs(1);
    (w, id)
}

async fn add(w: &mut World, args: Value) -> Resp {
    rpc(&mut w.app, None, call("add_journal_entry", args)).await
}

#[tokio::test]
async fn mcp_journal_agents_write_the_ai_journal_only() {
    let (mut w, human) = world().await;

    let r = add(&mut w, json!({"kind": "did", "title": "  Shipped it "})).await;
    let d = data(&r);
    assert_eq!(d["journal"], "ai");
    assert_eq!(d["author_kind"], "agent");
    assert_eq!(
        (d["title"].as_str(), d["body_md"].as_str()),
        (Some("Shipped it"), Some(""))
    );
    assert_eq!(d["tags"], json!([]));
    let mine = d["id"].as_str().unwrap().to_owned();

    // Agent updates only its own entries, not human ones.
    let r = rpc(
        &mut w.app,
        None,
        call(
            "update_journal_entry",
            json!({"entry_id": human, "title": "no"}),
        ),
    )
    .await;
    assert_eq!(code(&r), "forbidden");

    let r = rpc(
        &mut w.app,
        None,
        call(
            "update_journal_entry",
            json!({"entry_id": mine, "done": true}),
        ),
    )
    .await;
    assert_eq!(code(&r), "DONE_ONLY_FOR_PLANS");

    let r = rpc(
        &mut w.app,
        None,
        call("update_journal_entry", json!({"entry_id": mine})),
    )
    .await;
    assert_eq!(code(&r), "NOTHING_TO_UPDATE");

    // A plan is ticked and reopened.
    let r = add(
        &mut w,
        json!({"kind": "plan", "title": "Do it", "tags": ["a", "b"]}),
    )
    .await;
    let plan = data(&r)["id"].as_str().unwrap().to_owned();
    for (done, ticked) in [(true, true), (false, false)] {
        let r = rpc(
            &mut w.app,
            None,
            call(
                "update_journal_entry",
                json!({"entry_id": plan, "done": done}),
            ),
        )
        .await;
        assert_eq!(data(&r)["done_at"].is_string(), ticked);
        assert_eq!(data(&r)["tags"], json!(["a", "b"]));
    }

    // Schema validation errors and title whitespace error.
    for (args, want) in [
        (
            json!({"kind": "poem", "title": "x"}),
            "kind: Invalid option: expected one of \"did\"|\"plan\"|\"idea\"|\"note\"",
        ),
        (
            json!({"kind": "did", "title": ""}),
            "title: Too small: expected string to have >=1 characters",
        ),
        (
            json!({"kind": "did", "title": "x", "bogus": 1}),
            "Unrecognized key: \"bogus\"",
        ),
        (
            json!({"kind": "did", "title": "x", "tags": ["1","2","3","4","5","6","7","8","9","10","11"]}),
            "tags: Too big: expected array to have <=10 items",
        ),
    ] {
        let r = add(&mut w, args).await;
        assert_eq!(
            fail(&r),
            Value::String(format!(
                "Input validation error: Invalid arguments for tool add_journal_entry: {want}"
            ))
        );
    }
    let r = add(&mut w, json!({"kind": "did", "title": "   "})).await;
    assert_eq!(code(&r), "INVALID_TITLE");
}

#[tokio::test]
async fn mcp_journal_list_filters_and_pages() {
    let (mut w, human) = world().await;
    let mut ids = Vec::new();
    for (kind, title) in [("did", "one"), ("note", "two"), ("plan", "three")] {
        w.app.advance_secs(1);
        let r = add(&mut w, json!({"kind": kind, "title": title})).await;
        ids.push(data(&r)["id"].as_str().unwrap().to_owned());
    }
    let list = |args: Value| call("list_journal_entries", args);
    let ids_of = |r: &Resp| -> Vec<String> {
        data(r)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_owned())
            .collect()
    };

    let r = rpc(&mut w.app, None, list(json!({}))).await;
    assert_eq!(
        ids_of(&r),
        [
            ids[2].clone(),
            ids[1].clone(),
            ids[0].clone(),
            human.clone()
        ]
    );
    let r = rpc(&mut w.app, None, list(json!({"journal": "human"}))).await;
    assert_eq!(ids_of(&r), std::slice::from_ref(&human));
    let r = rpc(&mut w.app, None, list(json!({"kind": "note"}))).await;
    assert_eq!(ids_of(&r), std::slice::from_ref(&ids[1]));
    let r = rpc(&mut w.app, None, list(json!({"since": NOW_PLUS}))).await;
    assert!(ids_of(&r).is_empty());
    let r = rpc(&mut w.app, None, list(json!({"since": "yesterday"}))).await;
    assert_eq!(
        fail(&r),
        Value::String("Input validation error: Invalid arguments for tool list_journal_entries: since: Invalid ISO datetime".into())
    );

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..4 {
        let mut a = json!({"limit": 2});
        if let Some(c) = &cursor {
            a["cursor"] = c.clone().into();
        }
        let r = rpc(&mut w.app, None, list(a)).await;
        seen.extend(ids_of(&r));
        match data(&r)["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
    }
    assert_eq!(
        seen,
        [ids[2].clone(), ids[1].clone(), ids[0].clone(), human]
    );
}

#[tokio::test]
async fn mcp_journal_active_project_and_archive() {
    let (mut w, _) = world().await;
    let p1 = w.p.clone();
    let p2 = w.public.clone();

    // Switching active project isolates journal entries.
    let _ = add(&mut w, json!({"kind": "note", "title": "In p1"})).await;
    set_active(&mut w.app, Some(&p2)).await;
    let r = rpc(&mut w.app, None, call("list_journal_entries", json!({}))).await;
    assert_eq!(data(&r)["entries"], json!([]));

    // Clearing active project returns NO_ACTIVE_PROJECT.
    set_active(&mut w.app, None).await;
    for (tool, args) in [
        ("list_journal_entries", json!({})),
        (
            "add_journal_entry",
            json!({"kind": "note", "title": "blocked"}),
        ),
        (
            "update_journal_entry",
            json!({"entry_id": "019a0000-0000-7000-8000-000000000001", "title": "x"}),
        ),
    ] {
        assert_eq!(
            code(&rpc(&mut w.app, None, call(tool, args)).await),
            "NO_ACTIVE_PROJECT",
            "{tool}"
        );
    }

    // Archived project keeps journal readable and refuses writes.
    set_active(&mut w.app, Some(&p1)).await;
    let ar = w
        .app
        .post(&format!("/v1/projects/{p1}/archive"), json!({}))
        .await;
    assert_eq!(ar.status, 200);
    let r = rpc(&mut w.app, None, call("list_journal_entries", json!({}))).await;
    assert_eq!(data(&r)["entries"].as_array().unwrap().len(), 2);
    let r = add(&mut w, json!({"kind": "note", "title": "late"})).await;
    assert_eq!(code(&r), "PROJECT_ARCHIVED");
}
