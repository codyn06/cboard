//! The visibility CTEs (read.ts / visibility.ts) and the publish mark (node-visibility.ts).
//!
//! A reader without project context (`:ctx` = 0) sees a hand-written node only when it is marked
//! public; repository-derived and project_context nodes stay hidden. A document page is hidden
//! unless every node it cites is visible to that reader. Parameters: `:pid` project, `:ctx`
//! read context, `:inc` include inactive (non-active lifecycle) rows.

use super::*;
use crate::{Db, DbError};
use cboard_core::time::Timestamp;

/// SQL: the node row (alias) is marked public.
pub(crate) fn marked(alias: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM graph_node_public np WHERE np.project_id={alias}.project_id AND np.node_id={alias}.id)"
    )
}

/// SQL: the node row (alias) is hand-written: not project_context and with no repo provenance.
pub(crate) fn hand_written(alias: &str, layer: &str) -> String {
    format!(
        "({layer}<>'project_context' AND NOT EXISTS (SELECT 1 FROM graph_node_provenance hp WHERE hp.project_id={alias}.project_id AND hp.id={alias}.id AND hp.revision={alias}.revision AND json_extract(hp.locator,'$.kind')='repo'))"
    )
}

/// SQL: all cited non-document nodes in `alias.body` exist as visible active non-document nodes.
fn cited_visible(alias: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM json_each(cite_ids({alias}.body)) m WHERE NOT EXISTS (
           SELECT 1 FROM graph_nodes c JOIN graph_node_heads ch ON ch.project_id=c.project_id AND ch.id=c.id AND ch.revision=c.revision
           JOIN graph_node_types ct ON ct.type=c.type
           WHERE c.project_id={alias}.project_id AND c.id=m.value AND c.lifecycle='active'
             AND ct.layer<>'documents' AND {} AND {}))",
        hand_written("c", "ct.layer"),
        marked("c")
    )
}

/// SQL boolean predicate for a node row (`alias`, joined with `graph_node_types` as `type_alias`)
/// visible to callers without project context (`:ctx = 0`).
pub(crate) fn public_visible(alias: &str, type_alias: &str) -> String {
    let hw = hand_written(alias, &format!("{type_alias}.layer"));
    let mk = marked(alias);
    let cited = cited_visible(alias);
    format!("({hw} AND {mk} AND ({type_alias}.layer<>'documents' OR {cited}))")
}

fn node_provenance() -> &'static str {
    "(SELECT json_group_array(json(x.locator)) FROM (SELECT p.locator FROM graph_node_provenance p WHERE p.project_id=g.project_id AND p.id=g.id AND p.revision=g.revision ORDER BY p.ordinal) x)"
}

/// The head rows of the nodes (`g`, `h`), joined in the order the planner picks.
pub(crate) const NODE_HEADS: &str = "graph_nodes g JOIN graph_node_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision";

/// The head rows of the edges (`g`, `h`).
pub(crate) const EDGE_HEADS: &str = "graph_edges g JOIN graph_edge_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision";

/// The node rows of [`NODE_HEADS`], one head at a time: old revisions are never visited.
pub(crate) const NODES_BY_HEAD: &str = "graph_node_heads h CROSS JOIN graph_nodes g ON h.project_id=:pid AND g.project_id=h.project_id AND g.id=h.id AND g.revision=h.revision";

/// SQL boolean over a head node `g` joined with its type `t`: the reader may see it.
pub(crate) fn node_where(include_documents: bool) -> String {
    let docs = if include_documents {
        ""
    } else {
        "AND t.layer<>'documents'"
    };
    let hw = hand_written("g", "t.layer");
    let mk = marked("g");
    let cited = cited_visible("g");
    format!(
        "{docs} AND (:inc OR g.lifecycle='active')
 AND (:ctx OR {hw}) AND (:ctx OR {mk}) AND (:ctx OR t.layer<>'documents' OR {cited})"
    )
}

/// SQL boolean: the node whose id is `id` is visible and its head passes `filter` (over alias `g`).
/// `id` must not use the aliases `g`, `h`, `t` or `c`.
pub(crate) fn node_visible(id: &str, include_documents: bool, filter: &str) -> String {
    let rest = node_where(include_documents);
    format!(
        "EXISTS (SELECT 1 FROM {NODES_BY_HEAD} JOIN graph_node_types t ON t.type=g.type
 WHERE h.id={id} AND ({filter}) {rest})"
    )
}

/// `WITH <candidate_ctes> n AS (...), e AS (...) ` with a trailing space. `node_filter` and
/// `edge_filter` are boolean SQL over alias `g`.
pub(crate) fn graph_visibility(
    include_documents: bool,
    edge_filter: &str,
    node_filter: &str,
    candidate_ctes: &str,
    recursive: bool,
) -> String {
    visibility_over(
        NODE_HEADS,
        EDGE_HEADS,
        include_documents,
        edge_filter,
        node_filter,
        candidate_ctes,
        recursive,
    )
}

/// [`graph_visibility`] with the FROM clauses of `n` and `e` chosen by the caller. `node_from` must
/// name the head node `g`, `edge_from` the edge row `g` at its head revision.
pub(crate) fn visibility_over(
    node_from: &str,
    edge_from: &str,
    include_documents: bool,
    edge_filter: &str,
    node_filter: &str,
    candidate_ctes: &str,
    recursive: bool,
) -> String {
    let mk = marked("g");
    let visible = node_where(include_documents);
    format!(
        "WITH {rec}{candidate_ctes}n AS MATERIALIZED (
 SELECT g.*, t.layer AS layer, {prov} AS provenance, {mk} AS is_public
 FROM {node_from}
 JOIN graph_node_types t ON t.type=g.type
 WHERE g.project_id=:pid AND ({node_filter}) {visible}
), e AS MATERIALIZED (
 SELECT g.*, (SELECT json_group_array(json(x.locator)) FROM (SELECT p.locator FROM graph_edge_provenance p WHERE p.project_id=g.project_id AND p.id=g.id AND p.revision=g.revision ORDER BY p.ordinal) x) AS provenance
 FROM {edge_from}
 WHERE g.project_id=:pid AND ({edge_filter})
 AND g.from_id IN (SELECT id FROM n) AND g.to_id IN (SELECT id FROM n)
 AND (:inc OR g.lifecycle='active')
 AND (:ctx OR NOT EXISTS (SELECT 1 FROM graph_edge_provenance p WHERE p.project_id=g.project_id AND p.id=g.id AND p.revision=g.revision AND json_extract(p.locator,'$.kind')='repo'))
) ",
        rec = if recursive { "RECURSIVE " } else { "" },
        prov = node_provenance(),
    )
}

/// `edgeCandidates`: the node filter that also admits the endpoints of the edges a read is
/// about, so those edges survive the endpoint join. `filter` takes the table alias.
pub(crate) fn edge_candidates(
    filter: impl Fn(&str) -> String,
    nodes: &str,
    heads_only: bool,
) -> String {
    let head = if heads_only {
        "JOIN graph_edge_heads head ON head.project_id=candidate.project_id AND head.id=candidate.id AND head.revision=candidate.revision"
    } else {
        ""
    };
    let f = filter("candidate");
    format!(
        "({nodes}) OR g.id IN (SELECT candidate.from_id FROM graph_edges candidate {head} WHERE candidate.project_id=:pid AND ({f})
          UNION SELECT candidate.to_id FROM graph_edges candidate {head} WHERE candidate.project_id=:pid AND ({f}))"
    )
}

/// [`graph_visibility`] for the edges whose ids are in the JSON array `:ids`.
///
/// INV: returns the rows of `graph_visibility` with the id filter, for every `:ctx`, `:inc` and
/// `include_documents`; its cost follows the number of ids, not the edges of the project.
pub(crate) fn edges_by_id(include_documents: bool) -> String {
    // SQLite reads `id IN (list)` as a reason to walk every edge of the project. CROSS JOIN pins
    // the list as the outer loop, so each id is one primary key lookup.
    let end = |column: &str| {
        format!(
            "SELECT candidate.{column} FROM json_each(:ids) x CROSS JOIN graph_edges candidate ON candidate.project_id=:pid AND candidate.id=x.value"
        )
    };
    let ends = format!("{} UNION {}", end("from_id"), end("to_id"));
    visibility_over(
        &format!("({ends}) y CROSS JOIN graph_node_heads h ON h.project_id=:pid AND h.id=y.from_id CROSS JOIN graph_nodes g ON g.project_id=h.project_id AND g.id=h.id AND g.revision=h.revision"),
        // DISTINCT: a repeated id must not repeat its edge.
        "(SELECT DISTINCT value FROM json_each(:ids)) x
         CROSS JOIN graph_edge_heads h ON h.project_id=:pid AND h.id=x.value
         CROSS JOIN graph_edges g ON g.project_id=h.project_id AND g.id=h.id AND g.revision=h.revision",
        include_documents,
        "1",
        "1",
        "",
        false,
    )
}

/// Edge visibility CTEs for a filter over alias `g` (`edgeBase`).
pub(crate) fn edge_base(
    include_documents: bool,
    filter: impl Fn(&str) -> String,
    nodes: &str,
) -> String {
    graph_visibility(
        include_documents,
        &filter("g"),
        &edge_candidates(&filter, nodes, true),
        "",
        false,
    )
}

/// Marks one hand-written node public or private (human principal with graph.publish; the caller
/// decided that). Idempotent; a change advances the graph revision so `changed_since` readers
/// without project context see it. 404 not_found for an unknown node, 400 NOT_PUBLISHABLE for a
/// repo-derived or project_context node. `CB451` when the project is archived.
pub fn set_node_public(
    db: &Db,
    now: Timestamp,
    project_id: &str,
    node_id: &str,
    value: bool,
    human_id: &str,
) -> GResult<Value> {
    let not_found = || GraphError::api(404, "not_found", "not_found");
    if !is_uuid(node_id) {
        return Err(not_found());
    }
    let (pid, nid) = (
        project_id.to_ascii_lowercase(),
        node_id.to_ascii_lowercase(),
    );
    let conn = db.writer();
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let run = || -> GResult<()> {
        let hw = hand_written("n", "t.layer");
        let rows = query_all(
            &conn,
            &format!(
                "SELECT {hw} AS hand_written FROM graph_node_heads h
                 JOIN graph_nodes n ON n.project_id=h.project_id AND n.id=h.id AND n.revision=h.revision
                 JOIN graph_node_types t ON t.type=n.type WHERE h.project_id=:pid AND h.id=:nid"
            ),
            &vec![(":pid", text(&pid)), (":nid", text(&nid))],
            |r| Ok(r.get::<_, i64>(0)? != 0),
        )?;
        let hand_written = *rows.first().ok_or_else(not_found)?;
        if value && !hand_written {
            return Err(GraphError::api(400, "NOT_PUBLISHABLE", "NOT_PUBLISHABLE"));
        }
        let head: i64 = conn
            .query_row(
                "SELECT revision FROM graph_sequences WHERE project_id=?1",
                [&pid],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let next = head + 1;
        let changed = if value {
            conn.execute(
                "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,set_at,graph_revision) VALUES(?1,?2,'human',?3,?4,?5) ON CONFLICT DO NOTHING",
                (&pid, &nid, human_id, now.to_string(), next),
            )?
        } else {
            conn.execute(
                "DELETE FROM graph_node_public WHERE project_id=?1 AND node_id=?2",
                (&pid, &nid),
            )?
        };
        if changed > 0 {
            conn.execute(
                "INSERT INTO graph_sequences(project_id,revision) VALUES(?1,?2) ON CONFLICT(project_id) DO UPDATE SET revision=excluded.revision",
                (&pid, next),
            )?;
        }
        Ok(())
    };
    match run() {
        Ok(()) => {
            conn.execute_batch("COMMIT").map_err(DbError::from)?;
            Ok(serde_json::json!({"id": node_id, "public": value}))
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        graph::test_seed::{seed, seed_edges, seed_id, seed_rows, SeedEdge, SeedRow},
        migrate::migrate,
        Db,
    };
    use rusqlite::named_params;

    const PID: &str = "00000000-0000-7000-8000-0000000000aa";

    /// `n` nodes in a ring of `n` edges.
    fn ring(n: usize) -> Db {
        let db = Db::open_in_memory().unwrap();
        migrate(&db).unwrap();
        let edges: Vec<SeedEdge> = (0..n)
            .map(|i| {
                let ends = (seed_id(1, i), seed_id(1, (i + 1) % n));
                (seed_id(2, i), ends.0, ends.1, "supports".into())
            })
            .collect();
        db.write(|conn| {
            conn.execute(
                "INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?1)",
                [PID],
            )?;
            seed(conn, PID, PID, n, 1)?;
            seed_edges(conn, PID, PID, &edges)
        })
        .unwrap();
        db
    }

    #[test]
    fn edges_by_id_never_walks_the_edges_of_the_project() {
        let db = ring(20);
        let conn = db.writer();
        for docs in [true, false] {
            let sql = format!("EXPLAIN QUERY PLAN {}SELECT * FROM e", edges_by_id(docs));
            let mut stmt = conn.prepare(&sql).unwrap();
            let plan: Vec<String> = stmt
                .query_map(
                    named_params! {":pid": PID, ":ctx": true, ":inc": false, ":ids": "[]"},
                    |r| r.get(3),
                )
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(
                !plan.iter().any(|s| s.contains("graph_nodes_type")),
                "every node of the project is read: {plan:#?}"
            );
            for step in &plan {
                let edge_table = ["candidate", "g USING", "graph_edges"]
                    .iter()
                    .any(|t| step.contains(t));
                assert!(
                    !(edge_table
                        && step.contains("graph_edges_")
                        && step.ends_with("(project_id=?)")),
                    "every edge of the project is read: {step}\n{plan:#?}"
                );
            }
        }
    }

    const OTHER: &str = "00000000-0000-7000-8000-0000000000bb";

    /// Every kind of row the id read has to filter, in two projects that share edge ids.
    fn mixed() -> Db {
        let db = Db::open_in_memory().unwrap();
        migrate(&db).unwrap();
        db.write(|conn| {
            for pid in [PID, OTHER] {
                conn.execute(
                    "INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?1)",
                    [pid],
                )?;
                let nodes: Vec<SeedRow> = (0..400)
                    .map(|i| SeedRow {
                        id: seed_id(1, i),
                        ty: if i == 7 { "document_page" } else { "symbol" }.into(),
                        title: format!("{pid} {i}"),
                        aliases: vec![],
                        lifecycle: "active".into(),
                        body: String::new(),
                        properties: None,
                        namespace: None,
                    })
                    .collect();
                seed_rows(conn, pid, pid, &nodes)?;
                let edges: Vec<SeedEdge> = (0..400)
                    .map(|i| {
                        let to = seed_id(1, (i + 1) % 400);
                        (seed_id(2, i), seed_id(1, i), to, "supports".into())
                    })
                    .collect();
                seed_edges(conn, pid, pid, &edges)?;
                // Unmarked nodes stay hidden from a reader without project context.
                for i in (0..400).filter(|i| i % 11 != 0) {
                    conn.execute(
                        "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,set_at,graph_revision) VALUES(?1,?2,'human',?1,'2026-01-01T00:00:00.000Z',1)",
                        [pid, &seed_id(1, i)],
                    )?;
                }
            }
            // Edge 1 has three revisions, edge 2 is superseded, node 20 is superseded.
            for (edge, revision, lifecycle) in
                [(1, 2, "active"), (1, 3, "active"), (2, 2, "superseded")]
            {
                conn.execute(
                    "INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,reason,created_by,contribution_id,graph_revision)
                     SELECT project_id,id,?3,type,from_id,to_id,'{\"v\":2}',derivation,?4,'r',created_by,contribution_id,graph_revision FROM graph_edges WHERE project_id=?1 AND id=?2 AND revision=1",
                    rusqlite::params![PID, seed_id(2, edge), revision, lifecycle],
                )?;
                conn.execute(
                    "UPDATE graph_edge_heads SET revision=?3 WHERE project_id=?1 AND id=?2",
                    rusqlite::params![PID, seed_id(2, edge), revision],
                )?;
            }
            conn.execute(
                "INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,client_key,properties,derivation,lifecycle,reason,created_by,contribution_id,graph_revision)
                 SELECT project_id,id,2,type,title,body,aliases,namespace,client_key,properties,derivation,'superseded','r',created_by,contribution_id,graph_revision FROM graph_nodes WHERE project_id=?1 AND id=?2",
                [PID, &seed_id(1, 20)],
            )?;
            conn.execute(
                "UPDATE graph_node_heads SET revision=2 WHERE project_id=?1 AND id=?2",
                [PID, &seed_id(1, 20)],
            )?;
            for ordinal in [0, 1] {
                conn.execute(
                    "INSERT INTO graph_edge_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,1,?3,?4)",
                    rusqlite::params![
                        PID,
                        seed_id(2, 30),
                        ordinal,
                        if ordinal == 0 { r#"{"kind":"url"}"# } else { r#"{"kind":"repo"}"# }
                    ],
                )?;
            }
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
        db
    }

    fn rows(conn: &Connection, sql: &str, ids: &str, ctx: bool, inc: bool) -> Vec<Vec<String>> {
        let mut stmt = conn
            .prepare(&format!("{sql}SELECT * FROM e ORDER BY id"))
            .unwrap();
        let names: Vec<String> = stmt.column_names().map(|c| c.to_string()).collect();
        let found = stmt
            .query_map(
                named_params! {":pid": PID, ":ctx": ctx, ":inc": inc, ":ids": ids},
                |r| {
                    (0..names.len())
                        .map(|i| {
                            r.get::<_, rusqlite::types::Value>(i)
                                .map(|v| format!("{}={v:?}", names[i]))
                        })
                        .collect()
                },
            )
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        found
    }

    #[test]
    fn edges_by_id_returns_what_the_id_filter_returns() {
        let db = mixed();
        let conn = db.writer();
        // The query `edges_by_id` replaced.
        let oracle = |docs| {
            let filter = |a: &str| format!("{a}.id IN (SELECT value FROM json_each(:ids))");
            let nodes = edge_candidates(filter, "0", false);
            graph_visibility(docs, &filter("g"), &nodes, "", false)
        };
        let e = |i| seed_id(2, i);
        // 1 and 2: revisions; 6 and 7: document endpoint; 19 and 20: superseded node; 30: repo.
        let special: Vec<String> = [1, 2, 6, 7, 10, 19, 20, 30].map(e).to_vec();
        let lists: [Vec<String>; 6] = [
            vec![],
            vec![e(1)],
            (0..300).map(e).collect(),
            vec![e(3), e(3), e(1), e(1)],
            vec![e(9999), "nope".into(), e(4)],
            special,
        ];
        let mut sizes = std::collections::BTreeSet::new();
        for ids in &lists {
            let ids = serde_json::to_string(ids).unwrap();
            for (ctx, inc, docs) in (0..8).map(|b| (b & 1 > 0, b & 2 > 0, b & 4 > 0)) {
                let want = rows(&conn, &oracle(docs), &ids, ctx, inc);
                let got = rows(&conn, &edges_by_id(docs), &ids, ctx, inc);
                assert_eq!(got, want, "ctx={ctx} inc={inc} docs={docs} ids={ids}");
                sizes.insert(got.len());
            }
        }
        assert!(sizes.len() > 6, "the filters never bit: {sizes:?}");
    }
}
