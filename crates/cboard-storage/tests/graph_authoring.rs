//! Warnings that keep the graph connected, and merges that move relations (#463, parts 2 and 3).
mod common;

use cboard_storage::graph::read::Reader;
use common::{node, prov, Fixture};
use serde_json::{json, Value};

fn warnings(r: &Value) -> Vec<&str> {
    let all = r["warnings"].as_array().unwrap();
    all.iter().map(|w| w["code"].as_str().unwrap()).collect()
}

fn edge(ty: &str, from: &Value, to: &Value) -> Value {
    json!({"type": ty, "from": from, "to": to, "provenance": prov()})
}

fn with_ref(r: &str, ty: &str, title: &str) -> Value {
    let mut n = node(ty, title, "");
    n["ref"] = r.into();
    n
}

#[test]
fn a_decision_that_supersedes_an_active_one_warns() {
    let fx = Fixture::new();
    let old = fx.apply(
        &json!({"contributionId": "a", "nodes": [node("decision", "Publish nothing on npm", "")]}),
    );
    let r = fx.apply(&json!({"contributionId": "b", "nodes": [with_ref("n", "decision", "Ship an installer package")],
        "edges": [edge("supersedes", &json!("n"), &old["nodeIds"][0])]}));
    assert!(warnings(&r).contains(&"SUPERSEDED_STILL_ACTIVE"), "{r}");
}

#[test]
fn a_node_linked_only_to_a_note_warns() {
    let fx = Fixture::new();
    let s =
        fx.apply(&json!({"contributionId": "a", "nodes": [node("status_update", "Week one", "")]}));
    let r = fx.apply(
        &json!({"contributionId": "b", "nodes": [with_ref("n", "decision", "Use two workers")],
        "edges": [edge("part_of", &json!("n"), &s["nodeIds"][0])]}),
    );
    assert!(warnings(&r).contains(&"NOTE_ONLY_LINK"), "{r}");
}

#[test]
fn a_relation_to_a_retired_node_and_a_repeated_one_warn() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        with_ref("c", "claim", "Herons eat fish"), with_ref("q", "question", "What do herons eat"),
        with_ref("o", "question", "Where do zebras sleep")],
        "edges": [edge("answers", &json!("c"), &json!("q"))]}));
    let (c, q, o) = (&r["nodeIds"][0], &r["nodeIds"][1], &r["nodeIds"][2]);
    let again = fx.apply(&json!({"contributionId": "b", "edges": [edge("answers", c, q)]}));
    assert!(warnings(&again).contains(&"REPEATED_RELATION"), "{again}");
    fx.apply(&json!({"contributionId": "c", "revisions": [
        {"nodeId": o, "expectedRevision": 1, "lifecycle": "withdrawn", "reason": "gone", "provenance": prov()}]}));
    let retired = fx.apply(&json!({"contributionId": "d", "edges": [edge("answers", c, o)]}));
    assert!(warnings(&retired).contains(&"INACTIVE_TARGET"), "{retired}");
}

#[test]
fn a_merge_moves_the_relations_of_the_merged_node() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        with_ref("keep", "claim", "Surviving finding about herons"),
        with_ref("gone", "claim", "Duplicate-ish zebra crossing note"),
        with_ref("q", "question", "Which one")],
        "edges": [edge("answers", &json!("gone"), &json!("q"))]}));
    let (keep, gone, q) = (&r["nodeIds"][0], &r["nodeIds"][1], &r["nodeIds"][2]);
    fx.apply(&json!({"contributionId": "b", "revisions": [
        {"nodeId": gone, "expectedRevision": 1, "lifecycle": "merged_into", "mergedInto": keep, "reason": "same", "provenance": prov()}]}));
    let moved = format!(
        "SELECT count(*) FROM graph_edge_heads h JOIN graph_edges e ON e.id=h.id AND e.revision=h.revision
         WHERE e.lifecycle='active' AND e.type='answers' AND e.from_id='{}' AND e.to_id='{}'",
        keep.as_str().unwrap(), q.as_str().unwrap()
    );
    assert_eq!(fx.count(&moved), 1);
}

fn merge(id: &str, pairs: &[(&Value, &Value)], edge_revisions: Value) -> Value {
    let revisions: Vec<Value> = pairs
        .iter()
        .map(|(gone, keep)| {
            json!({"nodeId": gone, "expectedRevision": 1, "lifecycle": "merged_into",
                "mergedInto": keep, "reason": "same", "provenance": prov()})
        })
        .collect();
    json!({"contributionId": id, "revisions": revisions, "edgeRevisions": edge_revisions})
}

/// Two claims to merge (keep, gone), a second such pair and a question.
fn claims(fx: &Fixture, edges: Value) -> (Vec<Value>, Vec<Value>) {
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        with_ref("keep", "claim", "Surviving finding about herons"),
        with_ref("gone", "claim", "Duplicate-ish zebra crossing note"),
        with_ref("keep2", "claim", "Lanterns burn paraffin"),
        with_ref("gone2", "claim", "Granite quarry opening hours"),
        with_ref("q", "question", "Which one")],
        "edges": edges}));
    let list = |k: &str| r[k].as_array().unwrap().clone();
    (list("nodeIds"), list("edgeIds"))
}

fn state(fx: &Fixture, edge: &Value) -> String {
    let id = edge.as_str().unwrap();
    fx.db
        .writer()
        .query_row(
            "SELECT e.lifecycle || ' ' || e.from_id || ' ' || e.to_id FROM graph_edge_heads h
             JOIN graph_edges e ON e.id=h.id AND e.revision=h.revision WHERE h.id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
}

fn line(lifecycle: &str, from: &Value, to: &Value) -> String {
    format!(
        "{lifecycle} {} {}",
        from.as_str().unwrap(),
        to.as_str().unwrap()
    )
}

#[test]
fn a_merge_withdraws_self_and_repeated_relations() {
    let fx = Fixture::new();
    let (n, e) = claims(
        &fx,
        json!([
            edge("supports", &json!("gone"), &json!("keep")),
            edge("answers", &json!("keep"), &json!("q")),
            edge("answers", &json!("gone"), &json!("q"))
        ]),
    );
    let r = fx.apply(&merge("m", &[(&n[1], &n[0])], json!([])));
    assert_eq!(r["edgeIds"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(state(&fx, &e[0]), line("withdrawn", &n[1], &n[0]));
    assert_eq!(state(&fx, &e[1]), line("active", &n[0], &n[4]));
    assert_eq!(state(&fx, &e[2]), line("withdrawn", &n[1], &n[4]));
}

#[test]
fn a_merge_of_contradicting_claims_is_refused() {
    let fx = Fixture::new();
    let (n, _) = claims(
        &fx,
        json!([edge("contradicts", &json!("gone"), &json!("keep"))]),
    );
    let r = fx.submit(&merge("m", &[(&n[1], &n[0])], json!([])));
    assert_eq!(r["conflicts"][0]["code"], "INVALID_MERGE", "{r}");
}

#[test]
fn both_ends_of_a_relation_can_be_merged_at_once() {
    let fx = Fixture::new();
    let (n, e) = claims(
        &fx,
        json!([edge("supports", &json!("gone"), &json!("gone2"))]),
    );
    fx.apply(&merge("m", &[(&n[1], &n[0]), (&n[3], &n[2])], json!([])));
    assert_eq!(state(&fx, &e[0]), line("active", &n[0], &n[2]));
}

#[test]
fn an_explicit_redirect_is_accepted_and_a_wrong_one_refused() {
    let fx = Fixture::new();
    let (n, e) = claims(&fx, json!([edge("answers", &json!("gone"), &json!("q"))]));
    let revision = |from: &Value| json!([{"edgeId": e[0], "expectedRevision": 1, "from": from, "to": n[4], "provenance": prov()}]);
    let wrong = fx.submit(&merge("m1", &[(&n[1], &n[0])], revision(&n[2])));
    assert_eq!(wrong["conflicts"][0]["code"], "INVALID_MERGE", "{wrong}");
    let r = fx.apply(&merge("m2", &[(&n[1], &n[0])], revision(&n[0])));
    assert_eq!(r["edgeIds"], json!([e[0]]));
}

#[test]
fn a_retired_target_or_another_link_does_not_warn() {
    let fx = Fixture::new();
    let old = fx.apply(&json!({"contributionId": "a", "nodes": [
        node("decision", "Publish nothing on npm", ""), node("status_update", "Week one", "")]}));
    let (d, s) = (&old["nodeIds"][0], &old["nodeIds"][1]);
    let r = fx.apply(&json!({"contributionId": "b",
        "nodes": [with_ref("n", "decision", "Ship an installer package")],
        "edges": [edge("supersedes", &json!("n"), d), edge("part_of", &json!("n"), s)],
        "revisions": [{"nodeId": d, "expectedRevision": 1, "lifecycle": "superseded", "provenance": prov()}]}));
    assert_eq!(warnings(&r), Vec::<&str>::new(), "{r}");
}

/// The locator kinds of the head revision of an edge.
fn sources(fx: &Fixture, edge: &Value) -> String {
    fx.db
        .writer()
        .query_row(
            "SELECT coalesce(group_concat(json_extract(p.locator,'$.kind')), '') FROM graph_edge_heads h
             JOIN graph_edge_provenance p ON p.project_id=h.project_id AND p.id=h.id AND p.revision=h.revision
             WHERE h.id=?1",
            [edge.as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap()
}

fn repo() -> Value {
    json!([{"kind": "repo", "repo": "acme/app", "path": "src/a.rs", "commit": "a".repeat(40), "startLine": 1, "endLine": 2}])
}

#[test]
fn a_moved_relation_keeps_its_own_provenance() {
    // A repo locator hides a relation from readers without project context.
    let fx = Fixture::new();
    let mut hidden = edge("answers", &json!("gone"), &json!("q"));
    hidden["provenance"] = repo();
    let (n, e) = claims(
        &fx,
        json!([hidden, edge("supports", &json!("gone"), &json!("keep2"))]),
    );
    let mut m = merge("m", &[(&n[1], &n[0])], json!([]));
    fx.apply(&m);
    assert_eq!(state(&fx, &e[0]), line("active", &n[0], &n[4]));
    assert_eq!(sources(&fx, &e[0]), "repo");
    // And a merge that cites the repository does not hide a public relation.
    m = merge("m2", &[(&n[0], &n[3])], json!([]));
    m["revisions"][0]["provenance"] = repo();
    fx.apply(&m);
    assert_eq!(state(&fx, &e[1]), line("active", &n[3], &n[2]));
    assert_eq!(sources(&fx, &e[1]), "url");
}

#[test]
fn a_merge_withdraws_nothing_outside_the_scope_of_its_author() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        with_ref("keep", "file", "src/heron.rs"), with_ref("gone", "file", "lib/zebra.rs"),
        with_ref("c", "claim", "Herons eat fish")],
        "edges": [edge("supports", &json!("c"), &json!("keep")), edge("supports", &json!("c"), &json!("gone"))]}));
    let m = merge("m", &[(&r["nodeIds"][1], &r["nodeIds"][0])], json!([]));
    let denied = fx.submit_as(&fx.actor.clone(), &["graph:context"], false, &m);
    assert_eq!(denied["conflicts"][0]["code"], "SCOPE_DENIED", "{denied}");
}

#[test]
fn a_contribution_cannot_leave_an_active_relation_on_a_node_it_merges() {
    let fx = Fixture::new();
    let (n, e) = claims(
        &fx,
        json!([
            edge("answers", &json!("keep2"), &json!("q")),
            edge("supports", &json!("gone"), &json!("gone2"))
        ]),
    );
    fx.apply(&json!({"contributionId": "w", "edgeRevisions": [
        {"edgeId": e[1], "expectedRevision": 1, "lifecycle": "withdrawn", "reason": "wrong", "provenance": prov()}]}));
    let refused = |id: &str, edges: Value, edge_revisions: Value| {
        let mut m = merge(id, &[(&n[1], &n[0])], edge_revisions);
        m["edges"] = edges;
        let r = fx.submit(&m);
        assert_eq!(r["conflicts"][0]["code"], "INVALID_MERGE", "{id}: {r}");
    };
    refused("new", json!([edge("answers", &n[1], &n[4])]), json!([]));
    refused(
        "against",
        json!([edge("contradicts", &n[1], &n[0])]),
        json!([]),
    );
    refused(
        "moved",
        json!([]),
        json!([{"edgeId": e[0], "expectedRevision": 1, "from": n[1], "provenance": prov()}]),
    );
    refused(
        "revived",
        json!([]),
        json!([{"edgeId": e[1], "expectedRevision": 2, "lifecycle": "active", "provenance": prov()}]),
    );
}

#[test]
fn a_moved_relation_that_repeats_an_explicitly_moved_one_is_withdrawn() {
    let fx = Fixture::new();
    let (n, e) = claims(
        &fx,
        json!([
            edge("answers", &json!("keep2"), &json!("q")),
            edge("answers", &json!("gone"), &json!("q"))
        ]),
    );
    fx.apply(&merge(
        "m",
        &[(&n[1], &n[0])],
        json!([{"edgeId": e[0], "expectedRevision": 1, "from": n[0], "provenance": prov()}]),
    ));
    assert_eq!(state(&fx, &e[0]), line("active", &n[0], &n[4]));
    assert_eq!(state(&fx, &e[1]), line("withdrawn", &n[1], &n[4]));
}

#[test]
fn a_merge_does_not_drop_a_public_relation_for_a_hidden_one() {
    let answers = |from: &str, hidden: bool| {
        let mut e = edge("answers", &json!(from), &json!("q"));
        if hidden {
            e["provenance"] = repo();
        }
        e
    };
    // The surviving node has the hidden copy.
    let fx = Fixture::new();
    let (n, e) = claims(&fx, json!([answers("gone", false), answers("keep", true)]));
    let withdraw = json!([{"edgeId": e[0], "expectedRevision": 1, "lifecycle": "withdrawn", "reason": "repeat", "provenance": prov()}]);
    let refused = fx.submit(&merge("m1", &[(&n[1], &n[0])], withdraw));
    assert_eq!(
        refused["conflicts"][0]["code"], "INVALID_MERGE",
        "{refused}"
    );
    fx.apply(&merge("m", &[(&n[1], &n[0])], json!([])));
    assert_eq!(state(&fx, &e[0]), line("active", &n[0], &n[4]));
    assert_eq!(sources(&fx, &e[0]), "url");
    // Two merged nodes, with the hidden copy first and last: the public one stays.
    for hidden_first in [true, false] {
        let fx = Fixture::new();
        let (n, e) = claims(
            &fx,
            json!([
                answers("gone", hidden_first),
                answers("gone2", !hidden_first)
            ]),
        );
        fx.apply(&merge("m", &[(&n[1], &n[0]), (&n[3], &n[0])], json!([])));
        let (public, hidden) = if hidden_first { (1, 0) } else { (0, 1) };
        assert_eq!(state(&fx, &e[public]), line("active", &n[0], &n[4]));
        assert!(state(&fx, &e[hidden]).starts_with("withdrawn"));
    }
}

/// Two claims supporting a file `gone` that a `graph:context` actor merges into the file `keep`.
fn files(fx: &Fixture) -> (Vec<Value>, Vec<Value>) {
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [
        with_ref("keep", "file", "src/heron.rs"), with_ref("gone", "file", "lib/zebra.rs"),
        with_ref("c", "claim", "Herons eat fish"), with_ref("d", "claim", "Lanterns burn paraffin"),
        with_ref("u", "status_update", "Week one")],
        "edges": [edge("supports", &json!("c"), &json!("gone")), edge("supports", &json!("d"), &json!("gone"))]}));
    let list = |k: &str| r[k].as_array().unwrap().clone();
    (list("nodeIds"), list("edgeIds"))
}

#[test]
fn a_refused_merge_names_the_relations_it_moved() {
    let fx = Fixture::new();
    let (n, e) = files(&fx);
    let mut m = merge("m", &[(&n[1], &n[0])], json!([]));
    // The merge is revisions[1].
    m["revisions"].as_array_mut().unwrap().insert(
        0,
        json!({"nodeId": n[4], "expectedRevision": 1, "body": "x", "provenance": prov()}),
    );
    for (item, body) in [(0, merge("m0", &[(&n[1], &n[0])], json!([]))), (1, m)] {
        let r = fx.submit_as(&fx.actor.clone(), &["graph:context"], false, &body);
        let moved: Vec<&Value> = r["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["message"].as_str().unwrap().contains("supports"))
            .collect();
        assert_eq!(moved.len(), 2, "{r}");
        for id in &e {
            let c = moved
                .iter()
                .find(|c| {
                    c["message"]
                        .as_str()
                        .unwrap()
                        .contains(id.as_str().unwrap())
                })
                .unwrap_or_else(|| panic!("{r}"));
            assert_eq!(c["code"], "SCOPE_DENIED", "{r}");
            assert_eq!(c["item"], item, "{r}");
            let merge = format!("{} into {}", n[1].as_str().unwrap(), n[0].as_str().unwrap());
            assert!(c["message"].as_str().unwrap().contains(&merge), "{r}");
        }
    }
}

#[test]
fn a_refused_edge_revision_of_the_author_keeps_its_own_item() {
    let fx = Fixture::new();
    let (_, e) = files(&fx);
    let revision =
        |id: &Value, v: i64| json!({"edgeId": id, "expectedRevision": v, "provenance": prov()});
    let r = fx.submit(
        &json!({"contributionId": "m", "edgeRevisions": [revision(&e[0], 1), revision(&e[1], 7)]}),
    );
    assert_eq!(
        r["conflicts"],
        json!([{"code": "STALE_REVISION", "message": "Edge revision changed.", "item": 1}])
    );
}

/// The claims keep, gone and gone2 and a question `q`; those named in `public` are marked so.
/// `gone` answers `q`.
fn marked(fx: &Fixture, public: &[&str], edges: Value) -> (Vec<Value>, Vec<Value>) {
    let nodes: Vec<Value> = [
        ("keep", "claim", "Surviving finding about herons"),
        ("gone", "claim", "Duplicate-ish zebra crossing note"),
        ("gone2", "claim", "Granite quarry opening hours"),
        ("q", "question", "Which one"),
    ]
    .iter()
    .map(|(r, ty, title)| {
        let mut n = with_ref(r, ty, title);
        n["public"] = public.contains(r).into();
        n
    })
    .collect();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": nodes, "edges": edges}));
    let list = |k: &str| r[k].as_array().unwrap().clone();
    (list("nodeIds"), list("edgeIds"))
}

fn answers(from: &str) -> Value {
    edge("answers", &json!(from), &json!("q"))
}

/// Whether a reader without project context sees the relation.
fn shown(fx: &Fixture, edge: &Value) -> bool {
    let conn = fx.db.writer();
    let public = Reader::new(&conn, &fx.project, false).unwrap();
    let page = public
        .query_edges(None, None, 100, false, None, None, false)
        .unwrap();
    page.to_string().contains(edge.as_str().unwrap())
}

#[test]
fn a_merge_that_would_expose_a_relation_is_refused() {
    let fx = Fixture::new();
    let (n, e) = marked(&fx, &["keep", "q"], json!([answers("gone")]));
    let r = fx.submit(&merge("m", &[(&n[1], &n[0])], json!([])));
    assert_eq!(r["status"], "returned", "{r}");
    assert_eq!(r["conflicts"].as_array().unwrap().len(), 1, "{r}");
    let c = &r["conflicts"][0];
    assert_eq!(c["code"], "INVALID_MERGE", "{r}");
    assert_eq!(c["item"], 0, "{r}");
    let message = c["message"].as_str().unwrap();
    for part in [&e[0], &n[1], &n[3]] {
        assert!(message.contains(part.as_str().unwrap()), "{r}");
    }
    assert!(
        message.contains("answers") && message.contains("edgeRevisions"),
        "{r}"
    );
    assert_eq!(state(&fx, &e[0]), line("active", &n[1], &n[3]));
    assert!(!shown(&fx, &e[0]));
}

#[test]
fn the_author_may_move_or_withdraw_a_relation_a_merge_would_expose() {
    for withdraw in [false, true] {
        let fx = Fixture::new();
        let (n, e) = marked(&fx, &["keep", "q"], json!([answers("gone")]));
        let mut revision = json!({"edgeId": e[0], "expectedRevision": 1, "provenance": prov()});
        if withdraw {
            revision["lifecycle"] = "withdrawn".into();
            revision["reason"] = "private".into();
        } else {
            revision["from"] = n[0].clone();
        }
        fx.apply(&merge("m", &[(&n[1], &n[0])], json!([revision])));
        assert_eq!(shown(&fx, &e[0]), !withdraw);
    }
}

#[test]
fn a_merge_that_exposes_nothing_is_not_refused() {
    let mut hidden = answers("gone");
    hidden["provenance"] = repo();
    for (public, relation) in [
        (&["gone", "q"][..], answers("gone")), // public into private
        (&["keep"][..], answers("gone")),      // the other end is private
        (&["keep", "q"][..], hidden),          // a repo source hides the relation
        (&["keep", "gone", "q"][..], answers("gone")), // it was visible already
    ] {
        let fx = Fixture::new();
        let (n, e) = marked(&fx, public, json!([relation]));
        fx.apply(&merge("m", &[(&n[1], &n[0])], json!([])));
        assert_eq!(state(&fx, &e[0]), line("active", &n[0], &n[3]));
    }
}

#[test]
fn a_mark_set_by_the_same_contribution_counts() {
    for (public, marked_end) in [(&["q"][..], 0), (&["keep"][..], 3)] {
        let fx = Fixture::new();
        let (n, _) = marked(&fx, public, json!([answers("gone")]));
        let mut m = merge("m", &[(&n[1], &n[0])], json!([]));
        m["revisions"].as_array_mut().unwrap().push(
            json!({"nodeId": n[marked_end], "expectedRevision": 1, "public": true, "provenance": prov()}),
        );
        let r = fx.submit(&m);
        assert_eq!(r["conflicts"][0]["code"], "INVALID_MERGE", "{r}");
    }
    // And a surviving node made private by it exposes nothing.
    let fx = Fixture::new();
    let (n, _) = marked(&fx, &["keep", "q"], json!([answers("gone")]));
    let mut m = merge("m", &[(&n[1], &n[0])], json!([]));
    m["revisions"].as_array_mut().unwrap().push(
        json!({"nodeId": n[0], "expectedRevision": 1, "public": false, "provenance": prov()}),
    );
    fx.apply(&m);
}

#[test]
fn of_two_repeats_the_visible_one_stays() {
    for visible in [0, 1] {
        let fx = Fixture::new();
        let name = ["gone", "gone2"][visible];
        let (n, e) = marked(
            &fx,
            &["keep", "q", name],
            json!([answers("gone"), answers("gone2")]),
        );
        fx.apply(&merge("m", &[(&n[1], &n[0]), (&n[2], &n[0])], json!([])));
        assert_eq!(state(&fx, &e[visible]), line("active", &n[0], &n[3]));
        assert!(state(&fx, &e[1 - visible]).starts_with("withdrawn"));
        assert!(shown(&fx, &e[visible]));
    }
}

#[test]
fn a_page_that_becomes_visible_by_the_same_contribution_counts() {
    let fx = Fixture::new();
    let mut secret = with_ref("s", "claim", "Herons eat fish");
    secret["public"] = false.into();
    let mut q = with_ref("q", "question", "Which one");
    q["public"] = true.into();
    let r = fx.apply(&json!({"contributionId": "a", "nodes": [secret, q]}));
    let (s, q) = (r["nodeIds"][0].clone(), r["nodeIds"][1].clone());
    let page = |name: &str, title: &str, cited: &Value, order: i64, public: bool| {
        json!({"ref": name, "type": "document_page", "title": title, "public": public, "provenance": prov(),
            "body": format!("Known. [[cite:{}]]", cited.as_str().unwrap()),
            "properties": {"document": "plan", "order": order}})
    };
    let r = fx.apply(&json!({"contributionId": "b", "nodes": [
        page("keep", "Birds of the lake", &s, 1, true), page("gone", "Quarry timetable", &q, 2, false)],
        "edges": [edge("mentions", &json!("gone"), &q)]}));
    let (n, e) = (&r["nodeIds"], &r["edgeIds"][0]);
    assert!(!shown(&fx, e));
    // The surviving page is marked, but hidden by the claim it cites until this publishes it.
    let mut m = merge("m", &[(&n[1], &n[0])], json!([]));
    m["revisions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"nodeId": s, "expectedRevision": 1, "public": true, "provenance": prov()}));
    let refused = fx.submit(&m);
    assert_eq!(
        refused["conflicts"][0]["code"], "INVALID_MERGE",
        "{refused}"
    );
    assert!(!shown(&fx, e));
}

#[test]
fn a_surviving_node_that_turns_repo_derived_exposes_nothing() {
    let fx = Fixture::new();
    let (n, e) = marked(&fx, &["keep", "q"], json!([answers("gone")]));
    let mut m = merge("m", &[(&n[1], &n[0])], json!([]));
    m["revisions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"nodeId": n[0], "expectedRevision": 1, "provenance": repo()}));
    fx.apply(&m);
    assert!(!shown(&fx, &e[0]));
}
