mod common;

use cboard_core::error::DbCode;
use cboard_storage::{
    graph::{contributions::get_contribution_status, read::Reader, GraphError},
    DbError,
};
use common::{node, prov, Fixture};
use serde_json::{json, Value};

fn codes(r: &Value) -> Vec<String> {
    r["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["code"].as_str().unwrap().to_owned())
        .collect()
}

fn ids(r: &Value, k: &str) -> Vec<String> {
    r[k].as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn graph_apply_is_atomic_and_numbers_revisions() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({
        "contributionId": "c1",
        "nodes": [
            {"ref": "q", "type": "question", "title": "What is it", "provenance": prov(), "status": "open"},
            {"ref": "c", "type": "claim", "title": "It is a thing", "provenance": prov()},
        ],
        "edges": [{"type": "answers", "from": "c", "to": "q", "provenance": prov()}],
    }));
    assert_eq!(
        (
            r["graphRevision"].as_i64(),
            ids(&r, "nodeIds").len(),
            ids(&r, "edgeIds").len()
        ),
        (Some(1), 2, 1)
    );
    let r2 = fx.submit(&json!({"contributionId": "c2", "nodes": [node("claim", "Another distinct claim here", "")],
        "edges": [{"type": "supports", "from": "00000000-0000-7000-8000-00000000aaaa", "to": ids(&r, "nodeIds")[0], "provenance": prov()}]}));
    // The first endpoint does not exist: returned, nothing applied, head unchanged.
    assert_eq!(r2["status"], "returned");
    assert_eq!(
        (codes(&r2), r2["graphRevision"].as_i64()),
        (vec!["INVALID_RELATION".to_owned()], Some(1))
    );
    assert_eq!(fx.count("SELECT count(*) FROM graph_nodes"), 2);
    assert_eq!(fx.count("SELECT revision FROM graph_sequences"), 1);
    // A returned receipt is still recorded (replays return it).
    assert_eq!(fx.count("SELECT count(*) FROM graph_contributions"), 2);
}

#[test]
fn graph_conflicts_apply_nothing() {
    let fx = Fixture::new();
    let a = fx
        .apply(&json!({"contributionId": "a", "nodes": [node("claim", "First claim title", "")]}));
    let node_id = ids(&a, "nodeIds")[0].clone();
    let r = fx.submit(&json!({"contributionId": "b",
        "nodes": [node("claim", "Brand new valid claim", "")],
        "revisions": [{"nodeId": node_id, "expectedRevision": 7, "body": "x", "provenance": prov()}]}));
    assert_eq!(r["status"], "returned");
    assert_eq!(r["conflicts"][0]["code"], "STALE_REVISION");
    assert_eq!(r["conflicts"][0]["currentRevision"], 1);
    assert!(ids(&r, "nodeIds").is_empty());
    assert_eq!(fx.count("SELECT count(*) FROM graph_nodes"), 1);
    assert_eq!(fx.count("SELECT count(*) FROM graph_node_heads"), 1);
}

#[test]
fn graph_replay_returns_the_stored_receipt() {
    let fx = Fixture::new();
    let body = json!({"contributionId": "same", "nodes": [node("claim", "Replay claim", "")]});
    let first = fx.apply(&body);
    let again = fx.submit(&body);
    assert_eq!(first, again);
    assert_eq!(fx.count("SELECT count(*) FROM graph_nodes"), 1);
    // Same id, different content or a different actor: the key is reused.
    let other = fx.submit(
        &json!({"contributionId": "same", "nodes": [node("claim", "Different claim", "")]}),
    );
    assert_eq!(codes(&other), vec!["IDEMPOTENCY_KEY_REUSED"]);
    let stranger = fx.submit_as("someone-else", &["graph:contribute"], false, &body);
    assert_eq!(codes(&stranger), vec!["IDEMPOTENCY_KEY_REUSED"]);
    assert_eq!(fx.count("SELECT count(*) FROM graph_contributions"), 1);
}

#[test]
fn graph_size_and_schema_limits() {
    let fx = Fixture::new();
    let nodes: Vec<Value> = (0..120)
        .map(|i| node("claim", &format!("claim number {i:03} zq"), ""))
        .collect();
    let edges: Vec<Value> = (0..81)
        .map(|_| json!({"type": "mentions", "from": "00000000-0000-7000-8000-00000000aaaa", "to": "00000000-0000-7000-8000-00000000bbbb", "provenance": prov()}))
        .collect();
    let r = fx.submit(&json!({"contributionId": "big", "nodes": nodes, "edges": edges}));
    assert_eq!(r["conflicts"][0]["code"], "SIZE_LIMIT");
    assert_eq!(r["status"], "returned");
    let bad = fx.submit(&json!({"contributionId": "shape", "nodes": [{"type": "claim"}]}));
    assert_eq!(
        (codes(&bad), bad["graphRevision"].as_i64()),
        (vec!["INVALID_SCHEMA".to_owned()], Some(0))
    );
    // A schema failure is not stored.
    assert_eq!(
        fx.count("SELECT count(*) FROM graph_contributions WHERE id='shape'"),
        0
    );
}

#[test]
fn graph_archived_project_is_a_typed_error() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "c", "nodes": [node("claim", "Before archive", "")]}));
    fx.db
        .writer()
        .execute("UPDATE projects SET archived_at='2027-01-01T00:00:00.000Z', archived_visibility='private'", [])
        .unwrap();
    let scopes = vec!["graph:contribute".to_owned()];
    let who = cboard_storage::graph::contributions::Contributor {
        project_id: &fx.project,
        actor_id: &fx.actor,
        scopes: &scopes,
        can_publish: false,
    };
    let err = cboard_storage::graph::contributions::submit_contribution(
        &fx.db,
        fx.tick(),
        &cboard_core::seams::SystemIdGen,
        &who,
        &json!({"contributionId": "d", "nodes": [node("claim", "After archive", "")]}),
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            GraphError::Db(DbError::Coded {
                code: DbCode::ProjectArchived,
                ..
            })
        ),
        "{err}"
    );
    // The failed attempt left nothing behind.
    assert_eq!(fx.count("SELECT count(*) FROM graph_contributions"), 1);
    assert_eq!(fx.count("SELECT count(*) FROM graph_nodes"), 1);
}

#[test]
fn graph_status_notes_must_supersede_their_predecessor() {
    let fx = Fixture::new();
    let first = fx.apply(&json!({"contributionId": "s1", "nodes": [
        {"ref": "g", "type": "requirement", "title": "Goal", "provenance": prov(), "status": "open"},
        {"ref": "s", "type": "status_update", "title": "Status one", "body": "a", "provenance": prov(), "status": "open"}],
        "edges": [{"type": "answers", "from": "s", "to": "g", "provenance": prov()}]}));
    let (goal, s1) = (
        ids(&first, "nodeIds")[0].clone(),
        ids(&first, "nodeIds")[1].clone(),
    );
    let bad = fx.submit(&json!({"contributionId": "s2", "nodes": [
        {"type": "status_update", "title": "Status two", "body": "b", "provenance": prov(), "status": "open"}],
        "edges": [{"type": "implements", "from": "00000000-0000-7000-8000-00000000aaaa", "to": goal, "provenance": prov()}]}));
    assert!(
        codes(&bad).contains(&"SUPERSESSION_REQUIRED".to_owned()),
        "{bad}"
    );
    let ok = fx.apply(&json!({"contributionId": "s3", "nodes": [
        {"ref": "n", "type": "status_update", "title": "Status three", "body": "c", "provenance": prov(), "status": "open"}],
        "edges": [{"type": "supersedes", "from": "n", "to": s1, "provenance": prov()}],
        "revisions": [{"nodeId": s1, "expectedRevision": 1, "lifecycle": "superseded", "status": "closed", "provenance": prov()}]}));
    assert_eq!(ok["graphRevision"], 2);
}

#[test]
fn graph_merged_into_lifecycle() {
    let fx = Fixture::new();
    let base = fx.apply(&json!({"contributionId": "m1", "nodes": [
        {"ref": "a", "type": "claim", "title": "Surviving finding about herons", "provenance": prov()},
        {"ref": "b", "type": "claim", "title": "Duplicate-ish zebra crossing note", "provenance": prov()},
        {"ref": "x", "type": "question", "title": "Which one", "provenance": prov()}],
        "edges": [{"type": "answers", "from": "b", "to": "x", "provenance": prov()}]}));
    let (a, b) = (
        ids(&base, "nodeIds")[0].clone(),
        ids(&base, "nodeIds")[1].clone(),
    );
    let edge = ids(&base, "edgeIds")[0].clone();
    let x = ids(&base, "nodeIds")[2].clone();
    // The incident edge moves with the merge, without an explicit edge revision.
    let r = fx.apply(&json!({"contributionId": "m3", "revisions": [
        {"nodeId": b, "expectedRevision": 1, "lifecycle": "merged_into", "mergedInto": a, "reason": "same", "provenance": prov()}]}));
    assert_eq!(ids(&r, "edgeIds"), vec![edge.clone()]);
    assert_eq!(fx.count(&format!("SELECT count(*) FROM graph_edges WHERE id='{edge}' AND revision=2 AND from_id='{a}' AND to_id='{x}'")), 1);
    assert_eq!(r["graphRevision"], 2);
    assert_eq!(fx.count(&format!("SELECT count(*) FROM graph_nodes WHERE id='{b}' AND lifecycle='merged_into' AND merged_into='{a}' AND revision=2")), 1);
    // A merged node keeps its redirect: reviving it is refused.
    let revive = fx.submit(&json!({"contributionId": "m4", "revisions": [
        {"nodeId": b, "expectedRevision": 2, "lifecycle": "active", "provenance": prov()}]}));
    assert!(
        codes(&revive).contains(&"INVALID_MERGE".to_owned()),
        "{revive}"
    );
    // A merge needs an active target of the same type.
    let wrong = fx.submit(&json!({"contributionId": "m5", "revisions": [
        {"nodeId": a, "expectedRevision": 1, "lifecycle": "merged_into", "mergedInto": x, "reason": "r", "provenance": prov()}]}));
    assert!(
        codes(&wrong).contains(&"INVALID_MERGE".to_owned()),
        "{wrong}"
    );
}

#[test]
fn graph_scopes_and_publish_rights() {
    let fx = Fixture::new();
    let claim = json!({"contributionId": "sc", "nodes": [node("claim", "Scoped claim", "")]});
    let denied = fx.submit_as(&fx.actor.clone(), &["graph:context"], false, &claim);
    assert_eq!(codes(&denied), vec!["SCOPE_DENIED"]);
    let code = json!({"contributionId": "sc2", "nodes": [{"type": "file", "title": "src/lib.rs", "provenance": [
        {"kind": "repo", "repo": "r", "commit": "a".repeat(40), "path": "src/lib.rs", "startLine": 1, "endLine": 9}]}]});
    assert_eq!(
        fx.submit_as(&fx.actor.clone(), &["graph:context"], false, &code)["status"],
        "applied"
    );
    // The public flag is ignored without the publish right, with a warning.
    let flagged = |id: &str| json!({"contributionId": id, "nodes": [{"type": "claim", "title": format!("Flagged {id} heron"), "provenance": prov(), "public": true}]});
    let no = fx.submit_as(
        &fx.actor.clone(),
        &["graph:contribute"],
        false,
        &flagged("p1"),
    );
    assert_eq!(no["status"], "applied");
    let wcodes: Vec<&str> = no["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert!(wcodes.contains(&"PUBLIC_NOT_ALLOWED"), "{no}");
    assert_eq!(fx.count("SELECT count(*) FROM graph_node_public"), 0);
    let yes = fx.submit(&flagged("p2"));
    assert!(
        yes["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["code"] != "PUBLIC_NOT_ALLOWED"),
        "{yes}"
    );
    assert_eq!(fx.count("SELECT count(*) FROM graph_node_public"), 1);
}

#[test]
fn graph_duplicates_and_client_keys() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "d1", "nodes": [{"type": "claim", "title": "Herons nest in tall trees", "provenance": prov(), "clientKey": "k1"}]}));
    let same_key = fx.submit(&json!({"contributionId": "d2", "nodes": [{"type": "claim", "title": "Completely other words", "provenance": prov(), "clientKey": "k1"}]}));
    assert_eq!(
        same_key["conflicts"][0]["message"],
        "Client key already exists."
    );
    let near = fx.submit(
        &json!({"contributionId": "d3", "nodes": [node("claim", "Herons nest in tall tree", "")]}),
    );
    assert_eq!(codes(&near), vec!["DUPLICATE_ENTITY"]);
    // Another type with the same title is not a duplicate.
    assert_eq!(fx.submit(&json!({"contributionId": "d4", "nodes": [node("idea", "Herons nest in tall trees", "")]}))["status"], "applied");
    let twice = fx.submit(&json!({"contributionId": "d5", "nodes": [node("claim", "Same title in batch", ""), node("claim", "Same title in batch", "")]}));
    // Node reports both the pairwise and the final-state duplicate.
    assert_eq!(codes(&twice), vec!["DUPLICATE_ENTITY", "DUPLICATE_ENTITY"]);
}

#[test]
fn graph_contribution_status_belongs_to_its_actor() {
    let fx = Fixture::new();
    let r =
        fx.apply(&json!({"contributionId": "st", "nodes": [node("claim", "Status claim", "")]}));
    let conn = fx.db.writer();
    assert_eq!(
        get_contribution_status(&conn, &fx.project, "st", &fx.actor).unwrap(),
        r
    );
    let err = get_contribution_status(&conn, &fx.project, "st", "other").unwrap_err();
    assert!(matches!(
        err,
        GraphError::Api {
            status: 404,
            code: "NOT_FOUND",
            ..
        }
    ));
}

#[test]
fn graph_document_page_rules() {
    let fx = Fixture::new();
    let base = fx
        .apply(&json!({"contributionId": "dp1", "nodes": [node("claim", "A cited finding", "")]}));
    let cited = ids(&base, "nodeIds")[0].clone();
    let page = |body: String, props: Value, id: &str, edges: Value| {
        json!({"contributionId": id, "nodes": [
        {"ref": "p", "type": "document_page", "title": "Overview", "body": body, "properties": props, "provenance": prov()}], "edges": edges})
    };
    let props = json!({"document": "prd", "order": 1, "overview": true});
    // Missing derived_from edge and an uncited paragraph are warnings, not conflicts.
    let w = fx.apply(&page(
        format!("Fact [[cite:{cited}]]\n\nUncited prose."),
        props.clone(),
        "dp2",
        json!([]),
    ));
    let wc: Vec<&str> = w["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["code"].as_str().unwrap())
        .collect();
    assert!(
        wc.contains(&"CITATION_EDGE_MISSING")
            && wc.contains(&"UNCITED_PARAGRAPH")
            && wc.contains(&"ORPHAN_NODE"),
        "{w}"
    );
    // Citing a missing node, a bad token and bad properties are conflicts.
    let bad = fx.submit(&page(
        "[[cite:00000000-0000-7000-8000-00000000aaaa]] [[cite:nope]]".into(),
        json!({"document": "Bad Slug"}),
        "dp3",
        json!([]),
    ));
    let bc = codes(&bad);
    assert!(
        bc.iter().filter(|c| *c == "INVALID_CITATION").count() == 2
            && bc.contains(&"INVALID_DOCUMENT_PAGE".to_owned()),
        "{bad}"
    );
    // Nothing may point at a page except a part_of from another page.
    let into_page = fx.submit(&json!({"contributionId": "dp4", "nodes": [node("claim", "Points at a page", "")],
        "edges": [{"type": "supports", "from": ids(&base, "nodeIds")[0], "to": ids(&w, "nodeIds")[0], "provenance": prov()}]}));
    assert!(
        codes(&into_page).contains(&"INVALID_RELATION".to_owned()),
        "{into_page}"
    );
}

/// A full-size contribution is all or nothing: one probable duplicate among 200 new nodes returns the
/// whole batch and writes no node, head or revision.
#[test]
fn a_200_node_contribution_with_one_duplicate_applies_nothing() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "seed", "nodes": [node("symbol", "crates/x/src/lib.rs#existing_symbol [00ff]", "")]}));
    let (heads, revision) = (
        fx.count("SELECT count(*) FROM graph_node_heads"),
        fx.count("SELECT revision FROM graph_sequences"),
    );
    let mut nodes: Vec<Value> = (0..199)
        .map(|i| {
            node(
                "symbol",
                &format!("crates/y/src/m{i}.rs#fresh_{i} [{i:04x}]"),
                "",
            )
        })
        .collect();
    nodes.insert(
        117,
        node("symbol", "crates/x/src/lib.rs#existing_symbol [00ff]", ""),
    );
    let r = fx.submit(&json!({"contributionId": "big", "nodes": nodes}));
    assert_eq!(r["status"], "returned", "{r}");
    assert_eq!(codes(&r), ["DUPLICATE_ENTITY"]);
    assert_eq!(r["conflicts"][0]["item"], 117);
    assert_eq!(fx.count("SELECT count(*) FROM graph_node_heads"), heads);
    assert_eq!(fx.count("SELECT revision FROM graph_sequences"), revision);
}

/// Superseding a node keeps its title, and the probe never counts a node as its own duplicate.
#[test]
fn superseding_a_node_with_an_unchanged_title_is_applied() {
    let fx = Fixture::new();
    let a = fx.apply(&json!({"contributionId": "a", "nodes": [node("symbol", "crates/x/src/lib.rs#kept_title [0a0a]", "")]}));
    let id = ids(&a, "nodeIds")[0].clone();
    fx.apply(&json!({"contributionId": "b", "revisions": [{"nodeId": id, "expectedRevision": 1,
        "lifecycle": "superseded", "reason": "Absent from repository snapshot", "provenance": prov()}]}));
}

/// Sources written before a commit of only zeros was refused stay readable.
#[test]
fn a_stored_zero_commit_still_reads() {
    let fx = Fixture::new();
    let cite = |commit: &str| json!({"kind": "repo", "repo": "acme/app", "path": "src/a.rs", "commit": commit, "startLine": 1, "endLine": 2});
    let mut claim = node("claim", "Herons nest early", "");
    claim["provenance"] = json!([cite(&"a".repeat(40))]);
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [claim]}));
    let id = ids(&r, "nodeIds")[0].clone();
    let zeros = "0".repeat(40);
    let conn = fx.db.writer();
    conn.execute(
        "INSERT INTO graph_node_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,1,1,?3)",
        (&fx.project, &id, cite(&zeros).to_string()),
    )
    .unwrap();
    let got = Reader::new(&conn, &fx.project, true)
        .unwrap()
        .get_node(&id, None, false)
        .unwrap();
    assert!(got.to_string().contains(&zeros), "{got}");
}
