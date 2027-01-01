//! The checks behind `cboard clean --check` (#463, part 1).
mod common;

#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use cboard_core::time::Timestamp;
use cboard_storage::graph::{clean::CHECKS, read::Reader};
use common::{prov, Fixture};
use serde_json::{json, Value};
use test_seed::{seed_id, seed_rows, SeedRow};

fn read(fx: &Fixture, f: impl Fn(&Reader<'_>) -> Value) -> Value {
    let conn = fx.db.writer();
    f(&Reader::new(&conn, &fx.project, true).unwrap())
}

fn check(fx: &Fixture, name: &str) -> Value {
    read(fx, |r| r.clean_check(name, None, 200, fx.last()).unwrap())
}

fn titles(page: &Value) -> Vec<&str> {
    let items = page["items"].as_array().unwrap();
    items.iter().map(|i| i["title"].as_str().unwrap()).collect()
}

fn node(r: &str, ty: &str, title: &str, status: &str) -> Value {
    json!({"ref": r, "type": ty, "title": title, "status": status, "provenance": prov()})
}

fn edge(ty: &str, from: &str, to: &str) -> Value {
    json!({"type": ty, "from": from, "to": to, "provenance": prov()})
}

fn retire(fx: &Fixture, contribution: &str, id: &Value) {
    fx.apply(&json!({"contributionId": contribution, "revisions": [
        {"nodeId": id, "expectedRevision": 1, "lifecycle": "withdrawn", "reason": "gone", "provenance": prov()}]}));
}

#[test]
fn a_node_linked_only_to_retired_nodes_is_an_orphan() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        node("cut", "claim", "Cut off finding about herons", "recorded"),
        node("old", "question", "Which bird was it", "open"),
        node("kept", "claim", "Linked zebra observation", "recorded"),
        node("live", "question", "What do stripes do", "open")],
        "edges": [edge("answers", "cut", "old"), edge("answers", "kept", "live")]}));
    assert_eq!(check(&fx, "orphans")["count"], 0);
    retire(&fx, "b", &r["nodeIds"][1]);
    let page = check(&fx, "orphans");
    assert_eq!(titles(&page), ["Cut off finding about herons"]);
    assert_eq!(page["items"][0]["id"], r["nodeIds"][0]);
    assert_eq!(page["items"][0]["revision"], 1);
}

#[test]
fn the_current_status_note_is_not_an_orphan() {
    let fx = Fixture::new();
    fx.apply(
        &json!({"contributionId": "a", "nodes": [node("s", "status_update", "Week one", "open")]}),
    );
    assert_eq!(check(&fx, "orphans")["count"], 0);
}

#[test]
fn an_active_node_that_another_supersedes_is_listed_with_it() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        node("old", "decision", "Publish nothing on npm", "accepted"),
        node("new", "decision", "Ship an installer package", "accepted")],
        "edges": [edge("supersedes", "new", "old")]}));
    let page = check(&fx, "supersededActive");
    assert_eq!(titles(&page), ["Publish nothing on npm"]);
    assert_eq!(page["items"][0]["by"][0]["id"], r["nodeIds"][1]);
}

#[test]
fn a_closed_note_that_is_still_active_is_listed() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "a", "nodes": [
        node("h", "handoff_note", "Finished handoff", "closed"),
        node("s", "status_update", "Week one", "open")]}));
    assert_eq!(titles(&check(&fx, "closedNotes")), ["Finished handoff"]);
}

#[test]
fn counts_and_pages_agree_for_every_check() {
    let fx = Fixture::new();
    let nodes: Vec<Value> = [
        "alpha herons",
        "brisk zebras",
        "candid otters",
        "dusty moles",
        "eager wrens",
    ]
    .iter()
    .map(|t| node(t.split(' ').next().unwrap(), "claim", t, "recorded"))
    .collect();
    fx.apply(&json!({"contributionId": "a", "nodes": nodes}));
    let counts = read(&fx, |r| r.clean_counts(fx.last()).unwrap());
    assert_eq!(counts["checks"]["orphans"], 5);
    for name in CHECKS {
        assert_eq!(counts["checks"][name], check(&fx, name)["count"], "{name}");
    }
    let (mut cursor, mut seen) = (None::<String>, Vec::new());
    loop {
        let page = read(&fx, |r| {
            r.clean_check("orphans", cursor.as_deref(), 2, fx.last())
                .unwrap()
        });
        assert_eq!(page["count"], 5);
        seen.extend(titles(&page).into_iter().map(str::to_owned));
        cursor = page["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen.len(), 5);
    seen.dedup();
    assert_eq!(seen.len(), 5);
}

#[test]
fn an_unknown_check_is_refused() {
    let fx = Fixture::new();
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let refused = reader.clean_check("nope", None, 10, fx.last());
    assert!(refused
        .unwrap_err()
        .to_string()
        .starts_with("invalid_check"));
}

/// A code-synced file node per `(path, lifecycle)` of repository `r`.
fn seed_files(fx: &Fixture, files: &[(&str, &str)]) {
    let files: Vec<_> = files.iter().map(|&(p, l)| ("r", p, l)).collect();
    seed_repo_files(fx, &files);
}

/// A code-synced file node per `(repository, path, lifecycle)`. Must run before any contribution.
fn seed_repo_files(fx: &Fixture, files: &[(&str, &str, &str)]) {
    seed(fx, files, vec![]);
}

/// The file nodes and `more` rows, in the one seeding a project can have.
fn seed(fx: &Fixture, files: &[(&str, &str, &str)], more: Vec<SeedRow>) {
    let mut rows: Vec<SeedRow> = (0..files.len())
        .map(|i| SeedRow {
            id: seed_id(0x77, i),
            ty: "file".into(),
            title: files[i].1.into(),
            aliases: vec![],
            lifecycle: files[i].2.into(),
            body: String::new(),
            properties: None,
            namespace: None,
        })
        .collect();
    rows.extend(more);
    fx.db
        .write(|c| {
            seed_rows(c, &fx.project, &fx.actor, &rows)?;
            for (row, (name, path, _)) in rows.iter().zip(files) {
                c.execute(
                    "INSERT INTO graph_node_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,1,0,?3)",
                    (&fx.project, &row.id, repo_in(name, path).to_string()),
                )?;
            }
            Ok::<(), rusqlite::Error>(())
        })
        .unwrap();
}

fn repo(path: &str) -> Value {
    repo_in("r", path)
}

fn repo_in(name: &str, path: &str) -> Value {
    json!({"kind": "repo", "repo": name, "commit": "0123456789abcdef0123456789abcdef01234567", "path": path, "startLine": 1, "endLine": 2})
}

fn citing(title: &str, paths: &[&str]) -> Value {
    let provenance: Vec<Value> = paths.iter().map(|p| repo(p)).collect();
    json!({"type": "claim", "title": title, "status": "recorded", "provenance": provenance})
}

#[test]
fn a_node_whose_files_are_all_deleted_is_listed() {
    let fx = Fixture::new();
    seed_files(
        &fx,
        &[
            ("gone.rs", "superseded"),
            ("old.md", "superseded"),
            ("here.rs", "active"),
        ],
    );
    fx.apply(&json!({"contributionId": "a", "nodes": [
        citing("Herons nest in the deleted module", &["old.md", "gone.rs", "gone.rs"]),
        citing("Zebras graze the surviving module", &["gone.rs", "here.rs"]),
        citing("Otters swim somewhere unrecorded", &["gone.rs", "never.rs"])]}));
    let page = check(&fx, "missingFiles");
    assert_eq!(titles(&page), ["Herons nest in the deleted module"]);
    assert_eq!(page["items"][0]["files"], json!(["gone.rs", "old.md"]));
    let health = read(&fx, |r| r.health(fx.last()).unwrap());
    assert_eq!(health["missingFiles"]["count"], 1);
}

fn citing_in(title: &str, name: &str, path: &str) -> Value {
    json!({"type": "claim", "title": title, "status": "recorded", "provenance": [repo_in(name, path)]})
}

#[test]
fn a_path_is_deleted_only_in_its_own_repository() {
    let fx = Fixture::new();
    seed_repo_files(
        &fx,
        &[
            ("owner/a", "src/lib.rs", "superseded"),
            ("owner/b", "src/lib.rs", "active"),
        ],
    );
    fx.apply(&json!({"contributionId": "a", "nodes": [
        citing_in("Herons nest in the first repository", "owner/a", "src/lib.rs"),
        citing_in("Zebras graze the second repository", "owner/b", "src/lib.rs"),
        citing_in("Otters swim in an unsynced repository", "owner/c", "src/lib.rs")]}));
    let page = check(&fx, "missingFiles");
    assert_eq!(titles(&page), ["Herons nest in the first repository"]);
    assert_eq!(page["items"][0]["files"], json!(["src/lib.rs"]));
}

#[test]
fn every_spelling_of_a_repository_is_one_repository() {
    let fx = Fixture::new();
    seed_repo_files(&fx, &[("owner/repo", "gone.rs", "superseded")]);
    let spellings = [
        ("alpha herons", "owner/repo"),
        ("brisk zebras", "https://github.com/Owner/Repo"),
        ("candid otters", "https://github.com/owner/repo.git/"),
        ("dusty moles", "git@github.com:owner/repo.git"),
        ("eager wrens", "ssh://git@github.com/owner/repo"),
    ];
    let nodes: Vec<Value> = spellings
        .iter()
        .map(|(title, name)| citing_in(title, name, "gone.rs"))
        .collect();
    fx.apply(&json!({"contributionId": "a", "nodes": nodes}));
    assert_eq!(check(&fx, "missingFiles")["count"], 5);
}

#[test]
fn repositories_that_only_end_the_same_are_apart() {
    for (deleted, other) in [
        ("https://github.com/owner/a", "https://gitlab.com/owner/a"),
        (
            "https://gitlab.com/x/tools/app",
            "https://gitlab.com/y/tools/app",
        ),
        ("https://git.test:8443/owner/a", "https://git.test/owner/a"),
        ("local:/x/tools/app/.git", "local:/y/tools/app/.git"),
    ] {
        let fx = Fixture::new();
        seed_repo_files(
            &fx,
            &[
                (deleted, "src/lib.rs", "superseded"),
                (other, "src/lib.rs", "active"),
            ],
        );
        fx.apply(&json!({"contributionId": "a", "nodes": [
            citing_in("Herons nest in the first repository", deleted, "src/lib.rs"),
            citing_in("Zebras graze the second repository", other, "src/lib.rs")]}));
        assert_eq!(
            titles(&check(&fx, "missingFiles")),
            ["Herons nest in the first repository"],
            "{deleted} and {other}"
        );
    }
}

/// Code sync stores the address of `origin` as Git has it, or `local:` and an id or a path.
#[test]
fn what_code_sync_stores_matches_the_other_spellings() {
    for (stored, cited) in [
        (
            "ssh://git@git.test:2222/x/tools/app.git",
            "https://git.test/x/tools/app",
        ),
        ("ssh://git@ssh.github.com:443/owner/a.git", "owner/a"),
        ("github.com:owner/a.git", "owner/a"),
        ("git@git.test:/srv/a.git", "ssh://git@git.test/srv/a"),
        ("C:\\repos\\a.git", "C:/repos/a"),
        ("local:/x/app/.git", "local:/x/app"),
        ("local:abc123", "local:abc123"),
        ("app", "app"),
    ] {
        let fx = Fixture::new();
        seed_repo_files(&fx, &[(stored, "gone.rs", "superseded")]);
        fx.apply(&json!({"contributionId": "a", "nodes": [
            citing_in("Herons nest in the deleted module", cited, "gone.rs")]}));
        assert_eq!(
            check(&fx, "missingFiles")["count"],
            1,
            "{stored} and {cited}"
        );
    }
}

#[test]
fn finished_work_with_nothing_open_beside_it_is_listed() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "a", "nodes": [
        node("alone", "task", "Paint the heron shed", "done"),
        node("named", "open_issue", "Zebra gate squeaks", "closed"),
        node("waits", "task", "Feed otters", "done"),
        node("open", "question", "Do moles dig at night", "open"),
        node("busy", "task", "Count the wrens", "open")],
        "edges": [edge("mentions", "named", "open"), edge("supports", "waits", "open")]}));
    assert_eq!(
        titles(&check(&fx, "finished")),
        ["Paint the heron shed", "Zebra gate squeaks"]
    );
}

#[test]
fn a_withdrawn_node_supersedes_nothing() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        node("old", "decision", "Publish nothing on npm", "accepted"),
        node("new", "decision", "Ship an installer package", "accepted")],
        "edges": [edge("supersedes", "new", "old")]}));
    retire(&fx, "b", &r["nodeIds"][1]);
    assert_eq!(check(&fx, "supersededActive")["count"], 0);
}

#[test]
fn a_malformed_cursor_is_refused() {
    let fx = Fixture::new();
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    for cursor in ["", "3", "a:1", "1:-2", "1:2:3"] {
        let refused = reader.clean_check("orphans", Some(cursor), 10, fx.last());
        let error = refused.unwrap_err().to_string();
        assert!(error.starts_with("invalid_cursor"), "{cursor}: {error}");
    }
}

#[test]
fn a_reader_without_context_learns_nothing_of_hidden_nodes() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "a", "nodes": [
        node("h", "handoff_note", "Finished handoff", "closed"),
        node("t", "task", "Paint the heron shed", "done"),
        node("old", "decision", "Publish nothing on npm", "accepted"),
        node("new", "decision", "Ship an installer package", "accepted")],
        "edges": [edge("supersedes", "new", "old")]}));
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, false).unwrap();
    let counts = reader.clean_counts(fx.last()).unwrap();
    for name in CHECKS {
        assert_eq!(counts["checks"][name], 0, "{name}");
    }
}

#[test]
fn health_reports_cut_off_and_closed_nodes() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "a", "nodes": [
        node("c", "claim", "Cut off finding about herons", "recorded"),
        node("h", "handoff_note", "Finished handoff", "closed")]}));
    let health = read(&fx, |r| r.health(fx.last()).unwrap());
    assert_eq!(health["orphans"]["count"], 1);
    assert_eq!(health["closedNotes"]["count"], 1);
    assert_eq!(
        health["closedNotes"]["examples"][0]["title"],
        "Finished handoff"
    );
    assert!(health.get("missingLinks").is_none());
}

#[test]
fn a_cursor_from_before_a_change_is_stale() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "a", "nodes": [
        node("a", "claim", "alpha herons", "recorded"),
        node("b", "claim", "brisk zebras", "recorded"),
        node("c", "claim", "candid otters", "recorded")]}));
    let first = read(&fx, |r| {
        r.clean_check("orphans", None, 2, fx.last()).unwrap()
    });
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    fx.apply(
        &json!({"contributionId": "b", "nodes": [node("d", "claim", "dusty moles", "recorded")]}),
    );
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let refused = reader.clean_check("orphans", Some(&cursor), 2, fx.last());
    let error = refused.unwrap_err().to_string();
    assert!(error.starts_with("stale_cursor"), "{error}");
}

#[test]
fn one_check_alone_finds_what_all_checks_together_find() {
    let fx = Fixture::new();
    // Contributions refuse duplicates, so two pairs are seeded.
    let twins: Vec<SeedRow> = [
        "Herons nest north",
        "Herons nest north",
        "Otters swim west",
        "Otters swim west",
    ]
    .iter()
    .enumerate()
    .map(|(i, title)| SeedRow {
        id: seed_id(0x78, i),
        ty: "claim".into(),
        title: (*title).into(),
        aliases: vec![],
        lifecycle: "active".into(),
        body: String::new(),
        properties: None,
        namespace: None,
    })
    .collect();
    let kept = [twins[2].id.clone(), twins[3].id.clone()];
    seed(&fx, &[("r", "gone.rs", "superseded")], twins);
    let big = "x".repeat(6_100);
    fx.apply(&json!({"contributionId": "a", "nodes": [
        node("old", "decision", "Publish nothing on npm", "accepted"),
        node("new", "decision", "Ship an installer package", "accepted"),
        node("h", "handoff_note", "Finished handoff", "closed"),
        node("s1", "status_update", "Week one", "open"),
        node("s2", "status_update", "Week two", "open"),
        node("t", "task", "Paint the heron shed", "done"),
        node("q", "question", "Do moles dig at night", "open"),
        node("u", "task", "Count the wrens", "weird"),
        {"type": "claim", "title": "A very long finding", "status": "recorded", "body": big, "provenance": prov()},
        citing("Zebras graze the deleted module", &["gone.rs"])],
        "edges": [edge("supersedes", "new", "old"), edge("contradicts", &kept[0], &kept[1])]}));
    let now = Timestamp::from_unix_ms(fx.last().unix_ms() + 30 * 86_400_000);
    let counts = read(&fx, |r| r.clean_counts(now).unwrap());
    let health = read(&fx, |r| r.health(now).unwrap());
    for name in CHECKS {
        let page = read(&fx, |r| r.clean_check(name, None, 200, now).unwrap());
        assert_eq!(page["count"], counts["checks"][name], "{name}");
        if !["missingLinks", "stalePages"].contains(name) {
            assert!(page["count"].as_u64() > Some(0), "{name}: {counts}");
            assert_eq!(page["count"], health[*name]["count"], "{name}");
        }
    }
    assert_eq!(check(&fx, "nearDuplicates")["count"], 1);
}
