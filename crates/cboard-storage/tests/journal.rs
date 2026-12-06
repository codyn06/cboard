mod common;

use cboard_core::error::DbCode;
use cboard_storage::{
    access::{AccessError, Principal},
    journal::{self, Query},
    projects,
};
use common::{coded, Local};
use serde_json::{json, Value};

fn status(r: Result<Value, AccessError>) -> (u16, String) {
    match r {
        Err(AccessError::Denied { status, code, .. }) => (status, code.to_owned()),
        other => panic!("expected a denial, got {other:?}"),
    }
}

fn create(l: &Local, who: &Principal, p: &str, body: Value) -> Result<Value, AccessError> {
    journal::create(&l.db, &l.ids, l.tick(), who, p, &body)
}

fn list(l: &Local, who: &Principal, p: &str, q: &Query) -> Result<Value, AccessError> {
    journal::list(&l.db.writer(), l.tick(), who, p, q)
}

fn titles(v: &Value) -> Vec<&str> {
    v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["title"].as_str().unwrap())
        .collect()
}

#[test]
fn journal_create_stores_a_human_entry_with_the_node_shape() {
    let l = Local::new();
    let p = l.project("P");
    let e = create(
        &l,
        &l.human(),
        &p,
        json!({"kind": "did", "title": "  Wrote it  ", "body_md": "# Body", "tags": ["a", " b "]}),
    )
    .unwrap();
    assert_eq!(e["journal"], "human");
    assert_eq!(
        (e["author_kind"].as_str(), e["author_id"].as_str()),
        (Some("human"), Some(l.user.as_str()))
    );
    assert_eq!(
        (
            e["title"].as_str(),
            e["body_md"].as_str(),
            e["tags"].clone()
        ),
        (Some("Wrote it"), Some("# Body"), json!(["a", "b"]))
    );
    assert!(e["done_at"].is_null());
    assert_eq!(e["created_at"], e["updated_at"]);
    let keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
    let mut want = [
        "id",
        "project_id",
        "journal",
        "author_id",
        "author_kind",
        "kind",
        "title",
        "body_md",
        "tags",
        "done_at",
        "created_at",
        "updated_at",
    ];
    want.sort_unstable();
    let mut got = keys.clone();
    got.sort_unstable();
    assert_eq!(got, want);
    // Defaults: empty body and tags.
    let e = create(&l, &l.human(), &p, json!({"kind": "note", "title": "x"})).unwrap();
    assert_eq!(
        (e["body_md"].as_str(), e["tags"].clone()),
        (Some(""), json!([]))
    );
}

#[test]
fn journal_limits_match_the_node_validators() {
    let l = Local::new();
    let p = l.project("P");
    let mk = |extra: Value| {
        let mut b = json!({"kind": "did", "title": "t"});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        create(&l, &l.human(), &p, b).map(|_| ())
    };
    let ok = |r: Result<(), AccessError>| r.is_ok();
    let code = |r: Result<(), AccessError>| match r {
        Err(AccessError::Denied {
            status: 400, code, ..
        }) => code,
        other => panic!("{other:?}"),
    };
    assert!(ok(mk(json!({"title": "x".repeat(200)}))));
    assert_eq!(code(mk(json!({"title": "x".repeat(201)}))), "INVALID_TITLE");
    assert_eq!(
        code(mk(json!({"title": "\u{1F600}".repeat(101)}))),
        "INVALID_TITLE",
        "UTF-16 units"
    );
    assert_eq!(code(mk(json!({"title": "   "}))), "INVALID_TITLE");
    assert_eq!(code(mk(json!({"title": 5}))), "INVALID_TITLE");
    assert_eq!(code(mk(json!({"title": "a\u{0}b"}))), "INVALID_TITLE");
    assert!(ok(mk(json!({"body_md": "x".repeat(20_000)}))));
    assert_eq!(
        code(mk(json!({"body_md": "x".repeat(20_001)}))),
        "INVALID_BODY_MD"
    );
    assert_eq!(code(mk(json!({"body_md": null}))), "INVALID_BODY_MD");
    assert!(ok(mk(json!({"tags": vec!["t"; 10]}))));
    assert_eq!(code(mk(json!({"tags": vec!["t"; 11]}))), "INVALID_TAGS");
    assert!(ok(mk(json!({"tags": ["x".repeat(40)]}))));
    assert_eq!(code(mk(json!({"tags": ["x".repeat(41)]}))), "INVALID_TAGS");
    assert_eq!(code(mk(json!({"tags": [""]}))), "INVALID_TAGS");
    assert_eq!(code(mk(json!({"tags": [" "]}))), "INVALID_TAGS");
    assert_eq!(code(mk(json!({"tags": "a"}))), "INVALID_TAGS");
    assert_eq!(code(mk(json!({"kind": "todo"}))), "INVALID_KIND");
    assert_eq!(code(mk(json!({"kind": null}))), "INVALID_KIND");
    // The table CHECKs and triggers are the backstop for anything that bypasses Rust.
    let r = l.db.writer().execute(
        "INSERT INTO journal_entries(id,project_id,journal,author_kind,author_id,kind,title,tags) VALUES('i1',?1,'human','human','u','did','t','[\"\"]')",
        [&p],
    );
    assert!(r.is_err());
}

#[test]
fn journal_people_write_the_human_journal_and_agents_the_ai_one() {
    let l = Local::new();
    let p = l.project("P");
    let (editor, viewer, stranger) = (l.new_user(), l.new_user(), l.new_user());
    l.add_member(&p, &editor, "editor");
    l.add_member(&p, &viewer, "viewer");
    let as_user = |u: &str| Principal::Human { id: u.to_owned() };
    let body = || json!({"kind": "idea", "title": "i"});
    assert!(create(&l, &as_user(&editor), &p, body()).is_ok());
    assert_eq!(
        status(create(&l, &as_user(&viewer), &p, body())),
        (403, "forbidden".into())
    );
    assert_eq!(
        status(create(&l, &as_user(&stranger), &p, body())),
        (404, "not_found".into())
    );
    assert_eq!(
        status(create(&l, &Principal::Anonymous, &p, body())),
        (404, "not_found".into())
    );
    assert_eq!(
        status(create(&l, &l.human(), &l.ids_str(), body())),
        (404, "not_found".into())
    );
    assert_eq!(
        status(create(&l, &l.human(), "not-a-uuid", body())),
        (404, "not_found".into())
    );

    let agent = l.agent(&p, &editor, &["graph:read", "graph:contribute"]);
    let e = create(&l, &agent, &p, body()).unwrap();
    assert_eq!(
        (e["journal"].as_str(), e["author_kind"].as_str()),
        (Some("ai"), Some("agent"))
    );
    let Principal::Agent(a) = &agent else {
        unreachable!()
    };
    assert_eq!(
        e["author_id"],
        a.id.as_str(),
        "agents author as their client id"
    );
    // Read-only agents and agents without graph:contribute cannot write; they can still read.
    let ro = l.agent(&p, &editor, &["graph:read"]);
    assert_eq!(
        status(create(&l, &ro, &p, body())),
        (403, "forbidden".into())
    );
    assert!(list(&l, &ro, &p, &Query::default()).is_ok());
    let board_only = l.agent(&p, &editor, &["board:write"]);
    assert_eq!(
        status(list(&l, &board_only, &p, &Query::default())),
        (404, "not_found".into())
    );
    // Anonymous and strangers cannot read, even on a public project.
    projects::set_visibility(&l.db, &l.ids, l.tick(), &l.user, &p, "public").unwrap();
    assert_eq!(
        status(list(&l, &Principal::Anonymous, &p, &Query::default())),
        (404, "not_found".into())
    );
    assert_eq!(
        status(list(&l, &as_user(&stranger), &p, &Query::default())),
        (404, "not_found".into())
    );
    assert_eq!(
        list(&l, &as_user(&viewer), &p, &Query::default()).unwrap()["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn journal_list_filters_hides_archived_and_pages_without_loops() {
    let l = Local::new();
    let p = l.project("P");
    let h = l.human();
    let mk = |t: &str, kind: &str| create(&l, &h, &p, json!({"kind": kind, "title": t})).unwrap();
    for i in 0..7 {
        mk(&format!("e{i}"), if i % 2 == 0 { "did" } else { "plan" });
    }
    let all = list(&l, &h, &p, &Query::default()).unwrap();
    assert_eq!(titles(&all), ["e6", "e5", "e4", "e3", "e2", "e1", "e0"]);
    assert!(all["next_cursor"].is_null());
    let mut seen = Vec::new();
    let mut q = Query {
        limit: Some(3.0),
        ..Query::default()
    };
    loop {
        let page = list(&l, &h, &p, &q).unwrap();
        seen.extend(titles(&page).iter().map(|s| (*s).to_owned()));
        match page["next_cursor"].as_str() {
            Some(c) => q.cursor = Some(c.to_owned()),
            None => break,
        }
    }
    assert_eq!(seen, ["e6", "e5", "e4", "e3", "e2", "e1", "e0"]);
    let plans = list(
        &l,
        &h,
        &p,
        &Query {
            kind: Some("plan".into()),
            ..Query::default()
        },
    )
    .unwrap();
    assert_eq!(titles(&plans), ["e5", "e3", "e1"]);
    let ai = list(
        &l,
        &h,
        &p,
        &Query {
            journal: Some("ai".into()),
            ..Query::default()
        },
    )
    .unwrap();
    assert!(titles(&ai).is_empty());
    // since is inclusive and accepts RFC 3339 and bare dates.
    let third = all["entries"][4]["created_at"].as_str().unwrap().to_owned();
    let since = list(
        &l,
        &h,
        &p,
        &Query {
            since: Some(third),
            ..Query::default()
        },
    )
    .unwrap();
    assert_eq!(titles(&since), ["e6", "e5", "e4", "e3", "e2"]);
    let day = list(
        &l,
        &h,
        &p,
        &Query {
            since: Some("2999-01-01".into()),
            ..Query::default()
        },
    )
    .unwrap();
    assert!(titles(&day).is_empty());
    // Bad inputs.
    let bad = |q: Query| match list(&l, &h, &p, &q) {
        Err(AccessError::Denied {
            status: 400, code, ..
        }) => code,
        other => panic!("{other:?}"),
    };
    for limit in [0.0, 201.0, 1.5, f64::NAN, -1.0] {
        assert_eq!(
            bad(Query {
                limit: Some(limit),
                ..Query::default()
            }),
            "INVALID_LIMIT"
        );
    }
    assert!(list(
        &l,
        &h,
        &p,
        &Query {
            limit: Some(200.0),
            ..Query::default()
        }
    )
    .is_ok());
    assert_eq!(
        bad(Query {
            cursor: Some("zz".into()),
            ..Query::default()
        }),
        "INVALID_CURSOR"
    );
    assert_eq!(
        bad(Query {
            cursor: Some(l.ids_str()),
            ..Query::default()
        }),
        "INVALID_CURSOR"
    );
    assert_eq!(
        bad(Query {
            since: Some("last week".into()),
            ..Query::default()
        }),
        "INVALID_SINCE"
    );
    assert_eq!(
        bad(Query {
            journal: Some("x".into()),
            ..Query::default()
        }),
        "INVALID_JOURNAL"
    );
    assert_eq!(
        bad(Query {
            kind: Some("x".into()),
            ..Query::default()
        }),
        "INVALID_KIND"
    );
    // A cursor from another project is refused.
    let other = l.project("Q");
    let foreign = create(&l, &h, &other, json!({"kind": "did", "title": "f"})).unwrap();
    assert_eq!(
        bad(Query {
            cursor: foreign["id"].as_str().map(str::to_owned),
            ..Query::default()
        }),
        "INVALID_CURSOR"
    );
}

#[test]
fn journal_paging_is_stable_when_created_at_ties() {
    let l = Local::new();
    let p = l.project("P");
    let now = l.tick();
    for i in 0..5 {
        journal::create(
            &l.db,
            &l.ids,
            now,
            &l.human(),
            &p,
            &json!({"kind": "did", "title": format!("t{i}")}),
        )
        .unwrap();
    }
    let mut seen = Vec::new();
    let mut q = Query {
        limit: Some(2.0),
        ..Query::default()
    };
    loop {
        let page = list(&l, &l.human(), &p, &q).unwrap();
        seen.extend(titles(&page).iter().map(|s| (*s).to_owned()));
        match page["next_cursor"].as_str() {
            Some(c) => q.cursor = Some(c.to_owned()),
            None => break,
        }
    }
    assert_eq!(
        seen,
        ["t4", "t3", "t2", "t1", "t0"],
        "id order breaks the tie, newest id first"
    );
}

#[test]
fn journal_update_and_done_follow_the_author_rules() {
    let l = Local::new();
    let p = l.project("P");
    let h = l.human();
    let editor = l.new_user();
    l.add_member(&p, &editor, "editor");
    let editor_p = Principal::Human { id: editor.clone() };
    let plan = create(
        &l,
        &h,
        &p,
        json!({"kind": "plan", "title": "plan", "tags": ["x"]}),
    )
    .unwrap();
    let did = create(&l, &h, &p, json!({"kind": "did", "title": "did"})).unwrap();
    let (plan_id, did_id) = (plan["id"].as_str().unwrap(), did["id"].as_str().unwrap());
    let upd = |who: &Principal, id: &str, patch: Value| {
        journal::update(&l.db, l.tick(), who, &p, id, &patch)
    };

    let e = upd(
        &h,
        plan_id,
        json!({"title": " New ", "body_md": "b", "tags": []}),
    )
    .unwrap();
    assert_eq!(
        (
            e["title"].as_str(),
            e["body_md"].as_str(),
            e["tags"].clone()
        ),
        (Some("New"), Some("b"), json!([]))
    );
    assert!(e["updated_at"].as_str() > e["created_at"].as_str());
    assert_eq!(
        status(upd(&h, plan_id, json!({}))),
        (400, "NOTHING_TO_UPDATE".into())
    );
    assert_eq!(
        status(upd(&h, plan_id, json!({"title": ""}))),
        (400, "INVALID_TITLE".into())
    );
    assert_eq!(
        status(upd(&h, plan_id, json!({"done": "yes"}))),
        (400, "INVALID_DONE".into())
    );
    assert_eq!(
        status(upd(&h, did_id, json!({"done": true}))),
        (400, "DONE_ONLY_FOR_PLANS".into())
    );
    // Another writer cannot change someone else's entry; unknown and malformed ids are 404.
    assert_eq!(
        status(upd(&editor_p, plan_id, json!({"title": "hijack"}))),
        (403, "forbidden".into())
    );
    assert_eq!(
        status(upd(&h, &l.ids_str(), json!({"title": "x"}))),
        (404, "not_found".into())
    );
    assert_eq!(
        status(upd(&h, "nope", json!({"title": "x"}))),
        (404, "not_found".into())
    );
    // An agent cannot touch a human entry either.
    let agent = l.agent(&p, &editor, &["graph:read", "graph:contribute"]);
    assert_eq!(
        status(upd(&agent, plan_id, json!({"title": "x"}))),
        (403, "forbidden".into())
    );

    // done: set via patch, timestamp kept on repeat, cleared by false.
    let d1 = upd(&h, plan_id, json!({"done": true})).unwrap();
    let stamp = d1["done_at"].as_str().unwrap().to_owned();
    let d2 = upd(&h, plan_id, json!({"done": true})).unwrap();
    assert_eq!(d2["done_at"], stamp.as_str());
    assert!(upd(&h, plan_id, json!({"done": false})).unwrap()["done_at"].is_null());
    // set_done toggles without a value, sets with one.
    let sd = |v: Option<Value>| journal::set_done(&l.db, l.tick(), &h, &p, plan_id, v.as_ref());
    assert!(!sd(None).unwrap()["done_at"].is_null());
    assert!(sd(None).unwrap()["done_at"].is_null());
    assert!(!sd(Some(json!(true))).unwrap()["done_at"].is_null());
    assert!(sd(Some(json!(false))).unwrap()["done_at"].is_null());
    assert_eq!(status(sd(Some(json!("x")))), (400, "INVALID_DONE".into()));
    assert_eq!(
        status(journal::set_done(&l.db, l.tick(), &h, &p, did_id, None)),
        (400, "DONE_ONLY_FOR_PLANS".into())
    );
}

#[test]
fn journal_remove_archives_and_freezes_the_entry() {
    let l = Local::new();
    let p = l.project("P");
    let h = l.human();
    let e = create(&l, &h, &p, json!({"kind": "did", "title": "gone"})).unwrap();
    let id = e["id"].as_str().unwrap();
    create(&l, &h, &p, json!({"kind": "did", "title": "kept"})).unwrap();
    journal::remove(&l.db, l.tick(), &h, &p, id).unwrap();
    assert_eq!(
        titles(&list(&l, &h, &p, &Query::default()).unwrap()),
        ["kept"]
    );
    let again = journal::remove(&l.db, l.tick(), &h, &p, id).unwrap_err();
    assert!(matches!(
        again,
        AccessError::Denied {
            status: 404,
            code: "not_found",
            ..
        }
    ));
    assert_eq!(
        l.count("SELECT count(*) FROM journal_entries"),
        2,
        "soft delete keeps the row"
    );
    // The trigger freezes an archived entry and protects identity columns.
    let r =
        l.db.writer()
            .execute("UPDATE journal_entries SET title='x' WHERE id=?1", [id]);
    assert_eq!(
        coded(r.map_err(Into::<cboard_storage::DbError>::into)).0,
        DbCode::Conflict
    );
    let kept: String =
        l.db.writer()
            .query_row(
                "SELECT id FROM journal_entries WHERE title='kept'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    let r = l.db.writer().execute(
        "UPDATE journal_entries SET kind='plan' WHERE id=?1",
        [&kept],
    );
    assert_eq!(
        coded(r.map_err(Into::<cboard_storage::DbError>::into)).0,
        DbCode::Conflict
    );
}

#[test]
fn journal_archived_projects_stay_readable_but_refuse_writes() {
    let l = Local::new();
    let p = l.project("P");
    let h = l.human();
    let e = create(&l, &h, &p, json!({"kind": "plan", "title": "p"})).unwrap();
    projects::archive(&l.db, &l.ids, l.tick(), &l.user, &p).unwrap();
    assert_eq!(titles(&list(&l, &h, &p, &Query::default()).unwrap()), ["p"]);
    assert_eq!(
        status(create(&l, &h, &p, json!({"kind": "did", "title": "x"}))),
        (409, "PROJECT_ARCHIVED".into())
    );
    let id = e["id"].as_str().unwrap();
    assert_eq!(
        status(journal::update(
            &l.db,
            l.tick(),
            &h,
            &p,
            id,
            &json!({"title": "x"})
        )),
        (409, "PROJECT_ARCHIVED".into())
    );
    assert!(journal::remove(&l.db, l.tick(), &h, &p, id).is_err());
    projects::restore(&l.db, &l.ids, l.tick(), &l.user, &p).unwrap();
    assert!(journal::remove(&l.db, l.tick(), &h, &p, id).is_ok());
}
