mod common;

use cboard_core::text::{norm_title, similarity};
use cboard_storage::graph::read::{GraphQuery, Reader};
use common::{node, prov, Fixture};
use serde_json::{json, Value};

fn titles(v: &Value) -> Vec<String> {
    v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["title"].as_str().unwrap().to_owned())
        .collect()
}

fn search(fx: &Fixture, ctx: bool, q: GraphQuery) -> Value {
    let conn = fx.db.writer();
    Reader::new(&conn, &fx.project, ctx)
        .unwrap()
        .query_graph(&q)
        .unwrap()
}

fn text(t: &str) -> GraphQuery {
    GraphQuery {
        text: Some(t.to_owned()),
        ..Default::default()
    }
}

#[test]
fn graph_similarity_matches_every_pg_trgm_pair() {
    let doc: Value = serde_json::from_str(include_str!("fixtures/pairs.json")).unwrap();
    let pairs = doc["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 62);
    let fx = Fixture::new();
    let conn = fx.db.writer();
    for p in pairs {
        let (a, b) = (p["a"].as_str().unwrap(), p["b"].as_str().unwrap());
        let want = p["similarity"].as_f64().unwrap();
        let got = similarity(a, b);
        assert!((got - want).abs() < 1e-6, "{a:?} ~ {b:?}: {got} vs {want}");
        // The SQL function is the same implementation.
        let sql: f64 = conn
            .query_row("SELECT similarity(?1, ?2)", (a, b), |r| r.get(0))
            .unwrap();
        assert!((sql - got).abs() < 1e-9);
        // Raw titles normalise (NFKC, lower, trim, collapse) to the captured text.
        let (ra, rb) = (p["raw_a"].as_str().unwrap(), p["raw_b"].as_str().unwrap());
        let raw_sim = similarity(&norm_title(ra), &norm_title(rb));
        let want_raw = p["similarity_after_pg_normalize"].as_f64().unwrap();
        assert!(
            (raw_sim - want_raw).abs() < 1e-6,
            "{ra:?} ~ {rb:?}: {raw_sim} vs {want_raw}"
        );
    }
}

#[test]
fn graph_similarity_nfkc_folds_compatibility_forms() {
    // Fullwidth letters, a ligature and odd spacing normalise to plain text before comparison.
    assert_eq!(
        norm_title("  \u{ff30}elican\u{3000}\u{fb01}nd  "),
        "pelican find"
    );
    assert!(
        (similarity(
            &norm_title("\u{ff30}elican  \u{fb01}nd"),
            &norm_title("pelican find")
        ) - 1.0)
            .abs()
            < 1e-6
    );
}

#[test]
fn graph_fts_rowids_follow_the_node_rows() {
    let fx = Fixture::new();
    fx.apply(&json!({"contributionId": "f1", "nodes": [node("claim", "Herons wade slowly", "body words here")]}));
    fx.apply(&json!({"contributionId": "f2", "nodes": [node("claim", "Otters swim quickly", "")]}));
    assert_eq!(fx.count("SELECT count(*) FROM graph_nodes_fts"), 2);
    assert_eq!(fx.count("SELECT count(*) FROM graph_nodes_tri"), 2);
    // Every index row has the rowid of its node row and the text of its node row.
    assert_eq!(
        fx.count(
            "SELECT count(*) FROM graph_nodes n JOIN graph_nodes_fts f ON f.rowid=n.row_id AND f.title=n.title
             WHERE n.row_id IN (SELECT rowid FROM graph_nodes_tri)"
        ),
        2
    );
    // The trigram index is keyed by the same rowid and covers title and body together.
    assert_eq!(
        fx.count(
            "SELECT count(*) FROM graph_nodes n WHERE n.title='Herons wade slowly'
             AND n.row_id IN (SELECT rowid FROM graph_nodes_tri WHERE graph_nodes_tri MATCH '\"slowly body\"')"
        ),
        1
    );
    assert_eq!(
        fx.count("SELECT count(*) FROM graph_nodes_fts WHERE graph_nodes_fts MATCH 'heron'"),
        1
    );
}

#[test]
fn graph_search_is_heads_only() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "h1", "nodes": [node("claim", "Cranes migrate south", "flamingo notes")]}));
    let id = r["nodeIds"][0].as_str().unwrap().to_owned();
    fx.apply(&json!({"contributionId": "h2", "revisions": [
        {"nodeId": id, "expectedRevision": 1, "body": "ibis notes", "provenance": prov()}]}));
    // Two rows are indexed, but only the head revision answers.
    assert_eq!(fx.count("SELECT count(*) FROM graph_nodes_fts"), 2);
    assert!(titles(&search(&fx, true, text("flamingo"))).is_empty());
    assert_eq!(
        titles(&search(&fx, true, text("ibis"))),
        ["Cranes migrate south"]
    );
    // A stem and a typo-free substring both find it.
    assert_eq!(
        titles(&search(&fx, true, text("migrating"))),
        ["Cranes migrate south"]
    );
}

#[test]
fn graph_keyset_cursor_pages_without_loops_or_skips() {
    let fx = Fixture::new();
    // Many nodes with identical text: ties everywhere, so only the id breaks them.
    for chunk in 0..6 {
        let nodes: Vec<Value> = (0..50)
            .map(|i| json!({"type": "claim", "title": format!("Tidal pool sample {}", chunk * 50 + i), "body": "tidal pool sample", "provenance": prov(),
                "aliases": []}))
            .collect();
        // Distinct titles that are not near-duplicates of each other would collide at 0.88; vary them.
        let nodes: Vec<Value> = nodes
            .into_iter()
            .enumerate()
            .map(|(i, mut n)| {
                n["title"] = json!(format!(
                    "{} {}",
                    ["alpha", "bravo", "charlie", "delta", "echo"][i % 5],
                    word(chunk * 50 + i)
                ));
                n["body"] = json!("tidal pool sample");
                n
            })
            .collect();
        let r = fx.submit(&json!({"contributionId": format!("k{chunk}"), "nodes": nodes}));
        assert_eq!(r["status"], "applied", "{r}");
    }
    for (label, base) in [
        ("listing", GraphQuery::default()),
        ("text", text("tidal pool sample")),
    ] {
        let mut seen: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let page = search(
                &fx,
                true,
                GraphQuery {
                    limit: Some(7),
                    cursor: cursor.clone(),
                    ..base.clone()
                },
            );
            for n in page["nodes"].as_array().unwrap() {
                seen.push(n["id"].as_str().unwrap().to_owned());
            }
            pages += 1;
            assert!(pages < 100, "{label}: cursor loops");
            match page["nextCursor"].as_str() {
                Some(c) => {
                    assert_ne!(
                        cursor.as_deref(),
                        Some(c),
                        "{label}: cursor did not advance"
                    );
                    cursor = Some(c.to_owned());
                }
                None => break,
            }
        }
        let mut sorted = seen.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            seen.len(),
            "{label}: a node was returned twice"
        );
        assert_eq!(seen.len(), 300, "{label}: skipped nodes");
        // The same query pages identically a second time.
        let again = search(
            &fx,
            true,
            GraphQuery {
                limit: Some(7),
                ..base.clone()
            },
        );
        assert_eq!(
            again["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            seen[..7]
                .to_vec()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
    }
}

/// A pronounceable, mutually dissimilar word for index `i`.
fn word(i: usize) -> String {
    const C: &[u8] = b"bcdfghjklmnpqrstvwxz";
    const V: &[u8] = b"aeiou";
    let (a, b, c, d) = (i % 20, (i / 20) % 5, (i / 100) % 20, (i / 7) % 5);
    format!(
        "{}{}{}{}{}{}",
        C[a] as char,
        V[b] as char,
        C[(c + i) % 20] as char,
        V[d] as char,
        C[(i * 7 + 3) % 20] as char,
        C[(i * 11 + 5) % 20] as char
    )
}

#[test]
fn graph_non_context_readers_see_only_published_hand_written_nodes() {
    let fx = Fixture::new();
    let r = fx.apply(&json!({"contributionId": "v1", "nodes": [
        node("claim", "Private heron claim", ""),
        {"type": "claim", "title": "Published heron claim", "provenance": prov(), "public": true},
        {"type": "file", "title": "src/heron.rs", "provenance": [
            {"kind": "repo", "repo": "r", "commit": "b".repeat(40), "path": "src/heron.rs", "startLine": 1, "endLine": 3}]}]}));
    assert_eq!(r["status"], "applied", "{r}");
    assert_eq!(
        titles(&search(&fx, false, text("heron"))),
        ["Published heron claim"]
    );
    assert_eq!(
        titles(&search(&fx, false, GraphQuery::default())),
        ["Published heron claim"]
    );
    let mut all = titles(&search(&fx, true, text("heron")));
    all.sort();
    assert_eq!(
        all,
        [
            "Private heron claim",
            "Published heron claim",
            "src/heron.rs"
        ]
    );
    // Direct node reads hide what a listing hides.
    let private_id = r["nodeIds"][0].as_str().unwrap();
    let conn = fx.db.writer();
    let public_view = Reader::new(&conn, &fx.project, false).unwrap();
    assert!(public_view.get_node(private_id, None, false).is_err());
    assert!(Reader::new(&conn, &fx.project, true)
        .unwrap()
        .get_node(private_id, None, false)
        .is_ok());
}

/// #312: docs-sync pointer nodes store a 512-byte excerpt, so graph search finds words inside the
/// excerpt and no longer finds text past it (accepted search-coverage loss; the full text is read
/// from the repo). The body here is what docs sync's excerpt() keeps of a long section.
#[test]
fn pointer_nodes_are_searchable_by_their_excerpt_only() {
    let fx = Fixture::new();
    let section = format!(
        "Alphaword opens it. {} Omegaword closes it.",
        "filler ".repeat(120)
    );
    let kept: String = section
        .char_indices()
        .take_while(|(i, _)| *i < 512)
        .map(|(_, c)| c)
        .collect();
    assert!(kept.contains("Alphaword") && !kept.contains("Omegaword"));
    let mut n = node("excerpt", "docs/long.md: Long", &kept);
    n["properties"] = json!({"path": "docs/long.md", "pointer": "repo", "excerptTruncated": true});
    fx.apply(&json!({"contributionId": "pointer-search", "nodes": [n]}));
    assert_eq!(
        titles(&search(&fx, true, text("alphaword"))),
        vec!["docs/long.md: Long"]
    );
    assert!(titles(&search(&fx, true, text("omegaword"))).is_empty());
}
