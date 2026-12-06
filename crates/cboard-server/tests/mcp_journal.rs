//! The journal tools over \`/mcp\` (ticket 4b): list_journal_entries, add_journal_entry and
//! update_journal_entry. The golden fixtures are replayed in capture order, then the rules the
//! fixtures do not reach: filters and paging, the AI journal only, ticking plans, scopes, archive.

mod common;
use common::{mcp::*, world::*, *};
use serde_json::{json, Value};

const NOW_PLUS: &str = "2999-01-01T00:00:00Z";

fn f(n: &str) -> String {
    format!("mcp/tools/{n}")
}

/// A world with the human plan of the capture (uuid#14) written through the REST journal.
async fn world() -> (World, String) {
    let mut w = World::new().await;
    let p = w.p.clone();
    let r = w
        .app
        .post(
            &format!("/v1/projects/{p}/journal"),
            json!({"kind": "plan", "title": "A plan", "body_md": "- [ ] step"}),
        )
        .await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    let id = r.json()["id"].as_str().unwrap().to_owned();
    w.app.bind("uuid#14", &id);
    w.app.advance_secs(1);
    (w, id)
}

#[tokio::test]
async fn mcp_journal_fixtures() {
    let (mut w, _) = world().await;
    let (rw, ro) = (w.rw.clone(), w.ro.clone());
    let br = issue(&mut w.app, &w.p.clone(), &["board:read"], 7).await;
    let app = &mut w.app;
    // A graph:read token reads journals but cannot write one: forbidden, not not_found.
    replay(app, &f("add_journal_entry-read-only"), Auth::Token(&ro)).await;
    replay(app, &f("add_journal_entry-invalid"), Auth::Token(&rw)).await;
    let r = replay(app, &f("add_journal_entry"), Auth::Token(&rw)).await;
    let entry = data(&r)["id"].as_str().unwrap().to_owned();
    app.bind("uuid#57", &entry);
    for n in [
        "list_journal_entries",
        "list_journal_entries-ai-limit",
        "list_journal_entries-limit-11",
    ] {
        replay(app, &f(n), Auth::Token(&rw)).await;
    }
    replay(app, &f("list_journal_entries-board-read"), Auth::Token(&br)).await;
    // Journals are members-only: a tokenless call is refused before dispatch.
    let r = replay(app, &f("list_journal_entries-anonymous"), Auth::None).await;
    assert_eq!(r.status, 401);
    for n in [
        "update_journal_entry",
        "update_journal_entry-human-entry",
        "update_journal_entry-missing",
    ] {
        replay(app, &f(n), Auth::Token(&rw)).await;
    }
}

async fn add(w: &mut World, token: &str, args: Value) -> Resp {
    let mut args = args;
    args["project_id"] = w.p.clone().into();
    rpc(&mut w.app, Some(token), call("add_journal_entry", args)).await
}

#[tokio::test]
async fn mcp_journal_agents_write_the_ai_journal_only() {
    let (mut w, human) = world().await;
    let rw = w.rw.clone();
    let r = add(
        &mut w,
        &rw,
        json!({"kind": "did", "title": "  Shipped it "}),
    )
    .await;
    let d = data(&r);
    assert_eq!(d["journal"], "ai");
    assert_eq!(d["author_kind"], "agent");
    // The title is trimmed, the body defaults to empty and the tags to none.
    assert_eq!(
        (d["title"].as_str(), d["body_md"].as_str()),
        (Some("Shipped it"), Some(""))
    );
    assert_eq!(d["tags"], json!([]));
    let mine = d["id"].as_str().unwrap().to_owned();
    // An agent changes its own entry, never a person's.
    let p = w.p.clone();
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call(
            "update_journal_entry",
            json!({"project_id": p, "entry_id": human, "title": "no"}),
        ),
    )
    .await;
    assert_eq!(code(&r), "forbidden");
    // done is for plans only.
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call(
            "update_journal_entry",
            json!({"project_id": p, "entry_id": mine, "done": true}),
        ),
    )
    .await;
    assert_eq!(code(&r), "DONE_ONLY_FOR_PLANS");
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call(
            "update_journal_entry",
            json!({"project_id": p, "entry_id": mine}),
        ),
    )
    .await;
    assert_eq!(code(&r), "NOTHING_TO_UPDATE");
    // A plan is ticked and reopened.
    let r = add(
        &mut w,
        &rw,
        json!({"kind": "plan", "title": "Do it", "tags": ["a", "b"]}),
    )
    .await;
    let plan = data(&r)["id"].as_str().unwrap().to_owned();
    for (done, ticked) in [(true, true), (false, false)] {
        let r = rpc(
            &mut w.app,
            Some(&rw),
            call(
                "update_journal_entry",
                json!({"project_id": p, "entry_id": plan, "done": done}),
            ),
        )
        .await;
        assert_eq!(data(&r)["done_at"].is_string(), ticked);
        assert_eq!(data(&r)["tags"], json!(["a", "b"]));
    }
    // Bad fields are the SDK's validation errors; the rest are the service's codes.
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
        let r = add(&mut w, &rw, args).await;
        assert_eq!(
            fail(&r),
            Value::String(format!(
                "Input validation error: Invalid arguments for tool add_journal_entry: {want}"
            ))
        );
    }
    let r = add(&mut w, &rw, json!({"kind": "did", "title": "   "})).await;
    assert_eq!(code(&r), "INVALID_TITLE");
}

#[tokio::test]
async fn mcp_journal_list_filters_and_pages() {
    let (mut w, human) = world().await;
    let (rw, p) = (w.rw.clone(), w.p.clone());
    let mut ids = Vec::new();
    for (kind, title) in [("did", "one"), ("note", "two"), ("plan", "three")] {
        w.app.advance_secs(1);
        let r = add(&mut w, &rw, json!({"kind": kind, "title": title})).await;
        ids.push(data(&r)["id"].as_str().unwrap().to_owned());
    }
    let list = |args: Value| {
        let mut a = args;
        a["project_id"] = p.clone().into();
        call("list_journal_entries", a)
    };
    let ids_of = |r: &Resp| -> Vec<String> {
        data(r)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_owned())
            .collect()
    };
    // Newest first, both journals; the filters narrow it.
    let r = rpc(&mut w.app, Some(&rw), list(json!({}))).await;
    assert_eq!(
        ids_of(&r),
        [
            ids[2].clone(),
            ids[1].clone(),
            ids[0].clone(),
            human.clone()
        ]
    );
    let r = rpc(&mut w.app, Some(&rw), list(json!({"journal": "human"}))).await;
    assert_eq!(ids_of(&r), std::slice::from_ref(&human));
    let r = rpc(&mut w.app, Some(&rw), list(json!({"kind": "note"}))).await;
    assert_eq!(ids_of(&r), std::slice::from_ref(&ids[1]));
    let r = rpc(&mut w.app, Some(&rw), list(json!({"since": NOW_PLUS}))).await;
    assert!(ids_of(&r).is_empty());
    let r = rpc(&mut w.app, Some(&rw), list(json!({"since": "yesterday"}))).await;
    assert_eq!(
        fail(&r),
        Value::String("Input validation error: Invalid arguments for tool list_journal_entries: since: Invalid ISO datetime".into())
    );
    // Pages of two keep the order and never repeat an entry.
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..4 {
        let mut a = json!({"limit": 2});
        if let Some(c) = &cursor {
            a["cursor"] = c.clone().into();
        }
        let r = rpc(&mut w.app, Some(&rw), list(a)).await;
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
async fn mcp_journal_scopes_and_projects() {
    let (mut w, _) = world().await;
    let (rw, p) = (w.rw.clone(), w.p.clone());
    let br = issue(&mut w.app, &p, &["board:read"], 7).await;
    // board:read reads the journal; it does not write it.
    let r = rpc(
        &mut w.app,
        Some(&br),
        call("list_journal_entries", json!({"project_id": p})),
    )
    .await;
    assert_eq!(data(&r)["entries"].as_array().unwrap().len(), 1);
    let r = add(&mut w, &br, json!({"kind": "note", "title": "x"})).await;
    assert_eq!(code(&r), "forbidden");
    // A token of another project sees nothing of this one.
    let other = w.public.clone();
    let r = rpc(
        &mut w.app,
        Some(&w.pubtok.clone()),
        call("list_journal_entries", json!({"project_id": p})),
    )
    .await;
    assert_eq!(code(&r), "not_found");
    let _ = other;
    // An archived project keeps its journal readable and refuses writes.
    w.app
        .post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call("list_journal_entries", json!({"project_id": p})),
    )
    .await;
    assert_eq!(data(&r)["entries"].as_array().unwrap().len(), 1);
    let r = add(&mut w, &rw, json!({"kind": "note", "title": "late"})).await;
    assert_eq!(code(&r), "PROJECT_ARCHIVED");
}
