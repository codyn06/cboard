//! Suggested relations: `cboard clean --check missingLinks` (#463, part 3).
mod common;

#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use cboard_storage::graph::read::Reader;
use common::{prov, Fixture};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use test_seed::{seed_edges, seed_id, seed_rows, Rng, SeedRow};

const ISSUE: &str = "https://github.com/acme/app/issues/12";

fn cites(url: &str) -> Value {
    json!([{"kind": "url", "ref": url}])
}

fn suggestions(fx: &Fixture) -> Vec<Value> {
    let conn = fx.db.writer();
    let reader = Reader::new(&conn, &fx.project, true).unwrap();
    let page = reader.clean_check("missingLinks", None, 200, fx.last());
    page.unwrap()["items"].as_array().unwrap().clone()
}

#[test]
fn a_node_that_cites_an_issue_is_offered_its_node() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        {"ref": "i", "type": "open_issue", "title": "#12 The app is slow", "status": "open", "provenance": cites(ISSUE)},
        {"ref": "c", "type": "claim", "title": "Bodies are read twice", "status": "recorded", "provenance": cites(ISSUE)}]}));
    let got = suggestions(&fx);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["rule"], "citesIssue");
    assert_eq!(got[0]["from"]["id"], r["nodeIds"][1]);
    assert_eq!(got[0]["to"]["id"], r["nodeIds"][0]);
    assert_eq!(got[0]["shared"], ISSUE);
}

#[test]
fn linked_nodes_get_no_suggestion() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "a", "nodes": [
        {"ref": "i", "type": "open_issue", "title": "#12 The app is slow", "status": "open", "provenance": cites(ISSUE)},
        {"ref": "c", "type": "claim", "title": "Bodies are read twice", "status": "recorded", "provenance": cites(ISSUE)}],
        "edges": [{"type": "supports", "from": "c", "to": "i", "provenance": prov()}]}));
    assert!(suggestions(&fx).is_empty());
}

fn claim(r: &str, title: &str, provenance: Value) -> Value {
    json!({"ref": r, "type": "claim", "title": title, "status": "recorded", "provenance": provenance})
}

fn issue(r: &str, title: &str, provenance: Value) -> Value {
    json!({"ref": r, "type": "open_issue", "title": title, "status": "open", "provenance": provenance})
}

fn file(path: &str) -> Value {
    file_in("acme/app", path)
}

fn file_in(repo: &str, path: &str) -> Value {
    json!([{"kind": "repo", "repo": repo, "path": path, "commit": "a".repeat(40), "startLine": 1, "endLine": 2}])
}

fn link(ty: &str, from: &str, to: &str) -> Value {
    json!({"type": ty, "from": from, "to": to, "provenance": prov()})
}

fn retire(fx: &Fixture, contribution: &str, id: &Value) {
    fx.apply(&json!({"contributionId": contribution, "revisions": [
        {"nodeId": id, "expectedRevision": 1, "lifecycle": "withdrawn", "reason": "gone", "provenance": prov()}]}));
}

#[test]
fn pulls_and_issues_share_numbers_across_spellings() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        claim("a", "Herons nest early", cites("https://github.com/Acme/App/issues/7/")),
        claim("b", "Zebras graze late", cites("https://github.com/acme/app/pull/7?x=1#top"))]}));
    let got = suggestions(&fx);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["rule"], "sameSource");
    assert_eq!(got[0]["from"]["id"], r["nodeIds"][1]);
    assert_eq!(got[0]["to"]["id"], r["nodeIds"][0]);
    assert_eq!(got[0]["shared"], "https://github.com/Acme/App/issues/7");
}

#[test]
fn an_issue_node_without_a_number_title_stands_for_its_only_issue() {
    let fx = Fixture::new();
    let pull = "https://github.com/acme/app/pull/9";
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        issue("i", "Startup is slow", cites(pull)),
        claim("c", "Herons nest early", cites(pull))]}));
    let got = suggestions(&fx);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["rule"], "citesIssue");
    assert_eq!(got[0]["to"]["id"], r["nodeIds"][0]);
    assert_eq!(got[0]["shared"], pull);
}

#[test]
fn a_file_is_shared_by_at_most_five_nodes() {
    let titles = ["Herons", "Zebras", "Otters", "Badgers", "Lynxes", "Moles"];
    for (count, pairs) in [(5, 10), (6, 0)] {
        let fx = Fixture::new();
        let nodes: Vec<Value> = titles[..count]
            .iter()
            .map(|t| claim(t, &format!("{t} were counted"), file("src/a.rs")))
            .collect();
        fx.apply(&json!({"contributionId": "a", "nodes": nodes}));
        let got = suggestions(&fx);
        assert_eq!(got.len(), pairs, "{got:?}");
        assert!(got
            .iter()
            .all(|g| g["rule"] == "sameFile" && g["shared"] == "src/a.rs"));
    }
}

#[test]
fn spellings_of_one_repository_share_a_file() {
    let url = "https://github.com/acme/app";
    let git = "https://github.com/acme/app.git";
    for (a, b, pairs) in [
        ("acme/app", "acme/app", 1),
        ("acme/app", url, 1),
        (url, git, 1),
        ("git@github.com:Acme/App.git", "github.com/acme/app/", 1),
        (
            "https://me@gitlab.com/org/app",
            "git@gitlab.com:org/app.git",
            1,
        ),
        ("acme/app", "acme/other", 0),
        (url, "https://gitlab.com/acme/app", 0),
        (
            "https://gitlab.com/a/tools/app",
            "https://gitlab.com/b/tools/app",
            0,
        ),
    ] {
        let fx = Fixture::new();
        fx.apply(&json!({"contributionId": "a", "nodes": [
            claim("a", "Herons nest early", file_in(a, "src/a.rs")),
            claim("b", "Zebras graze late", file_in(b, "src/a.rs"))]}));
        let got = suggestions(&fx);
        assert_eq!(got.len(), pairs, "{a} {b}: {got:?}");
        assert!(got
            .iter()
            .all(|g| g["rule"] == "sameFile" && g["shared"] == "src/a.rs"));
    }
}

#[test]
fn a_pair_is_listed_once_under_its_best_rule() {
    let fx = Fixture::new();
    let both = json!([cites(ISSUE)[0], file("src/a.rs")[0]]);
    fx.apply(&json!({"contributionId": "a", "nodes": [
        claim("a", "Herons nest early", both.clone()), claim("b", "Zebras graze late", both)]}));
    let got = suggestions(&fx);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["rule"], "sameSource");
}

#[test]
fn retired_nodes_are_never_suggested() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        claim("a", "Herons nest early", cites(ISSUE)), claim("b", "Zebras graze late", cites(ISSUE))]}));
    retire(&fx, "b", &r["nodeIds"][0]);
    assert!(suggestions(&fx).is_empty());
}

#[test]
fn a_node_left_with_retired_links_is_offered_the_replacement() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        claim("f", "Herons nest early", prov()), claim("old", "Zebras graze late", prov()),
        claim("mid", "Otters swim far", prov()), claim("new", "Badgers dig deep", prov())],
        "edges": [link("supports", "f", "old"), link("supersedes", "mid", "old"), link("supersedes", "new", "mid")]}));
    retire(&fx, "b", &r["nodeIds"][1]);
    retire(&fx, "c", &r["nodeIds"][2]);
    // A withdrawn node does not count as a replacement, so the chain stops there.
    assert!(suggestions(&fx).is_empty());

    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        claim("f", "Herons nest early", prov()), claim("old", "Zebras graze late", prov()),
        claim("new", "Badgers dig deep", prov())],
        "edges": [link("supports", "f", "old"), link("supersedes", "new", "old")]}));
    retire(&fx, "b", &r["nodeIds"][1]);
    let got = suggestions(&fx);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["rule"], "replacement");
    assert_eq!(got[0]["from"]["id"], r["nodeIds"][0]);
    assert_eq!(got[0]["to"]["id"], r["nodeIds"][2]);
    assert_eq!(got[0]["shared"], r["nodeIds"][1]);
}

#[test]
fn a_reader_without_context_sees_no_hidden_node() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        claim("a", "Herons nest early", cites(ISSUE)), claim("b", "Zebras graze late", cites(ISSUE)),
        claim("h", "Otters swim far", cites(ISSUE))]}));
    let conn = fx.db.writer();
    conn.execute("DELETE FROM graph_node_public", []).unwrap();
    for id in &r["nodeIds"].as_array().unwrap()[..2] {
        conn.execute(
            "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) VALUES(?1,?2,'agent',?3,1)",
            (&fx.project, id.as_str().unwrap(), &fx.actor),
        )
        .unwrap();
    }
    let public = Reader::new(&conn, &fx.project, false).unwrap();
    let page = public.clean_check("missingLinks", None, 200, fx.last());
    let items = page.unwrap()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["from"]["id"], r["nodeIds"][1]);
    assert_eq!(items[0]["to"]["id"], r["nodeIds"][0]);
}

/// A suggestion that is missing for no visible reason would reveal the relation.
#[test]
fn a_hidden_relation_does_not_show_in_the_suggestions() {
    let fx = Fixture::new();
    let mut hidden = link("supports", "a", "b");
    hidden["provenance"] = file("src/a.rs");
    let mut nodes = [
        claim("a", "Herons nest early", cites(ISSUE)),
        claim("b", "Zebras graze late", cites(ISSUE)),
    ];
    for n in &mut nodes {
        n["public"] = true.into();
    }
    fx.apply(&json!({"contributionId": "a", "nodes": nodes, "edges": [hidden]}));
    assert!(suggestions(&fx).is_empty());
    let conn = fx.db.writer();
    let public = Reader::new(&conn, &fx.project, false).unwrap();
    let page = public
        .clean_check("missingLinks", None, 200, fx.last())
        .unwrap();
    assert_eq!(page["count"], 1, "{page}");
}

#[test]
fn a_large_graph_is_checked_quickly() {
    let fx = Fixture::new();
    let rows: Vec<SeedRow> = (0..3000)
        .map(|i| SeedRow {
            id: seed_id(1, i),
            ty: "claim".into(),
            title: format!("Finding {i}"),
            aliases: vec![],
            lifecycle: if i % 10 == 0 { "withdrawn" } else { "active" }.into(),
            body: String::new(),
            properties: None,
            namespace: None,
        })
        .collect();
    let mut rng = Rng::new(7);
    let edges: Vec<_> = (0..60_000)
        .map(|i| {
            let mut end = || seed_id(1, (rng.next() % 3000) as usize);
            (seed_id(2, i), end(), end(), "supports".to_owned())
        })
        .collect();
    fx.db
        .write(|c| {
            seed_rows(c, &fx.project, &fx.actor, &rows)?;
            seed_edges(c, &fx.project, &fx.actor, &edges)?;
            for (i, row) in rows.iter().enumerate() {
                let url = json!({"kind": "url", "ref": format!("https://github.com/acme/app/issues/{}", i / 4)});
                let repo = file(&format!("src/{}.rs", i % 700))[0].clone();
                for (ordinal, locator) in [url, repo].iter().enumerate() {
                    c.execute(
                        "INSERT INTO graph_node_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,1,?3,?4)",
                        (&fx.project, &row.id, ordinal as i64, locator.to_string()),
                    )?;
                }
            }
            Ok::<(), rusqlite::Error>(())
        })
        .unwrap();
    let start = Instant::now();
    assert!(!suggestions(&fx).is_empty());
    let took = start.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
}
