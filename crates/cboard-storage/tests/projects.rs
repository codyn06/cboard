mod common;

use cboard_core::{error::DbCode, seams::IdGen};
use cboard_storage::{
    graph::contributions::{submit_contribution, Contributor},
    projects, tokens, users,
};
use common::{coded, node, Local};
use serde_json::json;

#[test]
fn projects_create_makes_owner_membership_and_default_boards() {
    let l = Local::new();
    let p = projects::create(&l.db, &l.ids, l.tick(), &l.user, "  My project  ", "public").unwrap();
    assert_eq!(p["title"], "My project");
    assert_eq!(p["visibility"], "public");
    let id = p["id"].as_str().unwrap();
    assert_eq!(
        l.count(&format!("SELECT count(*) FROM project_members WHERE project_id='{id}' AND role='owner' AND user_id='{}'", l.user)),
        1
    );
    let boards: Vec<(String, String, String, String)> = l
        .db
        .writer()
        .prepare("SELECT surface, name, created_by_kind, created_by FROM whiteboards WHERE project_id=?1 ORDER BY surface")
        .unwrap()
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        boards,
        vec![
            (
                "ai".into(),
                "AI board".into(),
                "system".into(),
                l.user.clone()
            ),
            (
                "human".into(),
                "Human board".into(),
                "system".into(),
                l.user.clone()
            ),
        ]
    );
    assert_eq!(
        l.count("SELECT count(*) FROM whiteboard_seq WHERE seq=0"),
        2
    );
    // Ids come from the IdGen seam and are lowercase UUIDs.
    assert_eq!(id, id.to_lowercase());
}

#[test]
fn projects_create_validates_title_visibility_and_user() {
    let l = Local::new();
    let mk =
        |title: &str, vis: &str| projects::create(&l.db, &l.ids, l.tick(), &l.user, title, vis);
    for bad in ["", "   ", &"x".repeat(201), &"\u{1F600}".repeat(101)] {
        assert_eq!(
            coded(mk(bad, "private")),
            (DbCode::BadInput, "title must be 1 to 200 characters".into()),
            "{}",
            bad.len()
        );
    }
    assert!(mk(&"x".repeat(200), "private").is_ok());
    assert!(mk(&"\u{1F600}".repeat(100), "private").is_ok());
    assert_eq!(coded(mk("ok", "secret")).0, DbCode::BadInput);
    let stranger = l.ids.new_id().to_string();
    let r = projects::create(&l.db, &l.ids, l.tick(), &stranger, "ok", "private");
    assert_eq!(coded(r), (DbCode::Forbidden, "unknown user".into()));
    // Failed calls wrote nothing.
    assert_eq!(l.count("SELECT count(*) FROM projects"), 2);
}

#[test]
fn projects_owner_cap_is_fifty_per_owner() {
    let l = Local::new();
    for i in 0..50 {
        l.project(&format!("p{i}"));
    }
    let r = projects::create(&l.db, &l.ids, l.tick(), &l.user, "one too many", "private");
    assert_eq!(coded(r), (DbCode::Conflict, "too many projects".into()));
    let other = l.new_user();
    assert!(projects::create(&l.db, &l.ids, l.tick(), &other, "fine", "private").is_ok());
    assert_eq!(l.count("SELECT count(*) FROM projects"), 51);
}

#[test]
fn projects_archive_and_restore_round_trip_with_events() {
    let l = Local::new();
    let id = l.project_for(&l.user.clone(), "Keep", "public");
    projects::archive(&l.db, &l.ids, l.tick(), &l.user, &id).unwrap();
    let row = |sql: &str| -> String { l.db.writer().query_row(sql, [&id], |r| r.get(0)).unwrap() };
    assert_eq!(
        row("SELECT visibility FROM projects WHERE id=?1"),
        "private"
    );
    assert_eq!(
        row("SELECT archived_visibility FROM projects WHERE id=?1"),
        "public"
    );
    let r = projects::archive(&l.db, &l.ids, l.tick(), &l.user, &id);
    assert_eq!(
        coded(r),
        (DbCode::Conflict, "project is already archived".into())
    );
    projects::restore(&l.db, &l.ids, l.tick(), &l.user, &id).unwrap();
    assert_eq!(row("SELECT visibility FROM projects WHERE id=?1"), "public");
    assert_eq!(
        l.count("SELECT count(*) FROM projects WHERE archived_at IS NOT NULL"),
        0
    );
    let r = projects::restore(&l.db, &l.ids, l.tick(), &l.user, &id);
    assert_eq!(
        coded(r),
        (DbCode::Conflict, "project is not archived".into())
    );
    let actions: Vec<String> = l
        .db
        .writer()
        .prepare("SELECT action FROM project_lifecycle_events WHERE project_id=?1 ORDER BY at, id")
        .unwrap()
        .query_map([&id], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(actions, ["archive", "restore"]);
}

#[test]
fn projects_lifecycle_is_owner_only_with_one_error_for_everyone_else() {
    let l = Local::new();
    let id = l.project("Mine");
    let (admin, viewer, stranger) = (l.new_user(), l.new_user(), l.new_user());
    l.add_member(&id, &admin, "admin");
    l.add_member(&id, &viewer, "viewer");
    let expected = (
        DbCode::Forbidden,
        "only the project owner may do this".to_owned(),
    );
    for who in [&admin, &viewer, &stranger] {
        assert_eq!(
            coded(projects::archive(&l.db, &l.ids, l.tick(), who, &id)),
            expected
        );
    }
    let missing = l.ids.new_id().to_string();
    assert_eq!(
        coded(projects::archive(
            &l.db,
            &l.ids,
            l.tick(),
            &l.user,
            &missing
        )),
        expected
    );
    assert_eq!(
        coded(projects::delete(
            &l.db,
            &l.ids,
            l.tick(),
            &admin,
            &id,
            "Mine"
        )),
        expected
    );
    // Upper-case ids from a URL work.
    projects::archive(&l.db, &l.ids, l.tick(), &l.user, &id.to_uppercase()).unwrap();
}

#[test]
fn projects_rename_and_visibility_follow_the_role_gate() {
    let l = Local::new();
    let id = l.project("Old");
    let (admin, editor, stranger) = (l.new_user(), l.new_user(), l.new_user());
    l.add_member(&id, &admin, "admin");
    l.add_member(&id, &editor, "editor");
    let t = || l.tick();
    // Role is checked before the title (viewer + bad title = 403, not 400).
    let r = projects::rename(&l.db, &l.ids, t(), &editor, &id, "");
    assert_eq!(
        coded(r),
        (DbCode::Forbidden, "not allowed for your role".into())
    );
    let r = projects::rename(&l.db, &l.ids, t(), &stranger, &id, "x");
    assert_eq!(coded(r), (DbCode::NotFound, "not found".into()));
    assert_eq!(
        coded(projects::rename(&l.db, &l.ids, t(), &admin, &id, "  ")).0,
        DbCode::BadInput
    );
    assert_eq!(
        projects::rename(&l.db, &l.ids, t(), &admin, &id, "  New  ").unwrap(),
        "New"
    );
    // Same title writes no event.
    projects::rename(&l.db, &l.ids, t(), &l.user, &id, "New").unwrap();
    assert_eq!(
        l.count("SELECT count(*) FROM project_lifecycle_events WHERE action='rename'"),
        1
    );
    let (old, new, name): (String, String, String) = l
        .db
        .writer()
        .query_row("SELECT old_value, new_value, project_name FROM project_lifecycle_events WHERE action='rename'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    assert_eq!(
        (old.as_str(), new.as_str(), name.as_str()),
        ("Old", "New", "New")
    );
    // Visibility is owner-only.
    let r = projects::set_visibility(&l.db, &l.ids, t(), &admin, &id, "public");
    assert_eq!(coded(r).0, DbCode::Forbidden);
    assert_eq!(
        coded(projects::set_visibility(
            &l.db,
            &l.ids,
            t(),
            &l.user,
            &id,
            "open"
        ))
        .0,
        DbCode::BadInput
    );
    assert_eq!(
        projects::set_visibility(&l.db, &l.ids, t(), &l.user, &id, "public").unwrap(),
        "public"
    );
    projects::set_visibility(&l.db, &l.ids, t(), &l.user, &id, "public").unwrap();
    assert_eq!(
        l.count("SELECT count(*) FROM project_lifecycle_events WHERE action='visibility'"),
        1
    );
    // Archived projects refuse both with CB409 (API: 409 CONFLICT).
    projects::archive(&l.db, &l.ids, t(), &l.user, &id).unwrap();
    let r = projects::rename(&l.db, &l.ids, t(), &l.user, &id, "Again");
    assert_eq!(coded(r), (DbCode::Conflict, "project is archived".into()));
    let r = projects::set_visibility(&l.db, &l.ids, t(), &l.user, &id, "private");
    assert_eq!(coded(r), (DbCode::Conflict, "project is archived".into()));
}

#[test]
fn projects_archived_guard_raises_cb451_on_writes() {
    let l = Local::new();
    let id = l.project("Frozen");
    projects::archive(&l.db, &l.ids, l.tick(), &l.user, &id).unwrap();
    let r = tokens::issue(
        &l.db,
        &l.ids,
        l.tick(),
        &l.user,
        &id,
        "x",
        &["graph:read".to_owned()],
        7,
    );
    assert_eq!(coded(r).0, DbCode::ProjectArchived);
    // Nothing of the failed issue stayed behind.
    assert_eq!(l.count("SELECT count(*) FROM agent_clients"), 0);
}

#[test]
fn projects_delete_requires_archive_and_exact_name_then_removes_everything() {
    let l = Local::new();
    let id = l.project("Doomed");
    let keep = l.project("Survivor");
    // Content in the doomed project and in the survivor: graph, journal, tokens, board rows.
    let scopes = ["graph:contribute".to_owned()];
    for p in [&id, &keep] {
        let who = Contributor {
            project_id: p,
            actor_id: &l.user,
            scopes: &scopes,
            can_publish: true,
        };
        let r = submit_contribution(&l.db, l.tick(), &l.ids, &who, &json!({"contributionId": "c1", "nodes": [node("claim", "A searchable claim", "body")]})).unwrap();
        assert_eq!(r["status"], "applied", "{r}");
        tokens::issue(
            &l.db,
            &l.ids,
            l.tick(),
            &l.user,
            p,
            "tok",
            &["graph:read".to_owned()],
            7,
        )
        .unwrap();
        l.db.writer()
            .execute(
                "INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title)
             VALUES (?1, ?2, 'human', 'human', ?3, 'note', 'n')",
                (format!("j-{p}"), p, &l.user),
            )
            .unwrap();
    }
    let r = projects::delete(&l.db, &l.ids, l.tick(), &l.user, &id, "Doomed");
    assert_eq!(
        coded(r),
        (
            DbCode::Conflict,
            "archive the project before deleting it".into()
        )
    );
    projects::archive(&l.db, &l.ids, l.tick(), &l.user, &id).unwrap();
    let r = projects::delete(&l.db, &l.ids, l.tick(), &l.user, &id, "doomed");
    assert_eq!(
        coded(r),
        (DbCode::BadInput, "confirmation name does not match".into())
    );
    let r = projects::delete(&l.db, &l.ids, l.tick(), &l.user, &id, "Doomed ");
    assert_eq!(coded(r).0, DbCode::BadInput);
    assert_eq!(
        l.count(&format!(
            "SELECT count(*) FROM graph_nodes WHERE project_id='{id}'"
        )),
        1
    );

    projects::delete(&l.db, &l.ids, l.tick(), &l.user, &id, "Doomed").unwrap();
    for table in [
        "projects",
        "project_members",
        "whiteboards",
        "journal_entries",
        "graph_nodes",
        "graph_node_heads",
        "graph_contributions",
        "graph_sequences",
        "agent_grants",
    ] {
        let col = if table == "projects" {
            "id"
        } else {
            "project_id"
        };
        assert_eq!(
            l.count(&format!("SELECT count(*) FROM {table} WHERE {col}='{id}'")),
            0,
            "{table}"
        );
        assert!(
            l.count(&format!(
                "SELECT count(*) FROM {table} WHERE {col}='{keep}'"
            )) > 0,
            "survivor {table}"
        );
    }
    assert_eq!(
        l.count("SELECT count(*) FROM agent_clients"),
        1,
        "only the survivor's client is left"
    );
    assert_eq!(l.count("SELECT count(*) FROM access_tokens"), 1);
    assert_eq!(
        l.count("SELECT count(*) FROM whiteboard_seq"),
        2,
        "survivor's two boards"
    );
    assert_eq!(
        l.count("SELECT count(*) FROM graph_nodes_fts WHERE graph_nodes_fts MATCH 'searchable'"),
        1
    );
    assert_eq!(l.count("SELECT count(*) FROM project_delete_guard"), 0);
    // The tombstone outlives the project, and cannot be changed.
    assert_eq!(l.count(&format!("SELECT count(*) FROM project_lifecycle_events WHERE project_id='{id}' AND action='delete' AND project_name='Doomed'")), 1);
    let r: Result<usize, cboard_storage::DbError> =
        l.db.writer()
            .execute("DELETE FROM project_lifecycle_events", [])
            .map_err(Into::into);
    assert_eq!(coded(r).0, DbCode::Internal);
}

#[test]
fn projects_failed_delete_rolls_back_completely() {
    let l = Local::new();
    let id = l.project("Rollback");
    projects::archive(&l.db, &l.ids, l.tick(), &l.user, &id).unwrap();
    // A graph row the delete order does not know about makes COMMIT/DELETE fail: everything is undone.
    l.db.writer()
        .execute_batch("CREATE TABLE zz_blocker(p TEXT REFERENCES projects(id))")
        .unwrap();
    l.db.writer()
        .execute("INSERT INTO zz_blocker VALUES (?1)", [&id])
        .unwrap();
    assert!(projects::delete(&l.db, &l.ids, l.tick(), &l.user, &id, "Rollback").is_err());
    assert_eq!(
        l.count(&format!(
            "SELECT count(*) FROM whiteboards WHERE project_id='{id}'"
        )),
        2
    );
    assert_eq!(l.count("SELECT count(*) FROM project_delete_guard"), 0);
    assert_eq!(l.count(&format!("SELECT count(*) FROM project_lifecycle_events WHERE project_id='{id}' AND action='delete'")), 0);
}

#[test]
fn projects_display_name_is_trimmed_and_validated() {
    let l = Local::new();
    assert_eq!(
        users::set_display_name(&l.db, &l.user, "  Ada  ").unwrap(),
        "Ada"
    );
    assert_eq!(
        users::get(&l.db.writer(), &l.user).unwrap().unwrap()["display_name"],
        "Ada"
    );
    assert_eq!(
        coded(users::set_display_name(&l.db, &l.user, " ")).0,
        DbCode::BadInput
    );
    assert_eq!(
        coded(users::set_display_name(&l.db, &l.user, &"x".repeat(201))).0,
        DbCode::BadInput
    );
    let nobody = l.ids.new_id().to_string();
    assert_eq!(
        coded(users::set_display_name(&l.db, &nobody, "x")),
        (DbCode::Forbidden, "unknown user".into())
    );
    assert!(users::get(&l.db.writer(), &nobody).unwrap().is_none());
}
