//! The reads as they were before #465/#461, kept as the oracle of the new ones, plus the generated
//! graph both run over. Compiled as `graph::read::oracle` (test builds only).
//! Timings: `cargo test --release -p cboard-storage --lib oracle::timing -- --ignored --nocapture`.

use super::*;
use crate::graph::visibility::edge_candidates;
use crate::{graph::test_seed::Rng, migrate::migrate, Db};
use rusqlite::params;
use std::time::Instant;

pub(super) fn node_sql() -> String {
    graph_visibility(true, "1", "g.id=:nodeid", "", false) + "SELECT * FROM n WHERE id=:nodeid"
}

pub(super) fn node_edges_sql() -> String {
    let filter = |a: &str| {
        format!("({a}.from_id=:nodeid OR {a}.to_id=:nodeid) AND (:ecur IS NULL OR {a}.id>:ecur)")
    };
    edge_base(true, filter, "g.id=:nodeid")
        + "SELECT * FROM e WHERE (from_id=:nodeid OR to_id=:nodeid) AND (:ecur IS NULL OR id>:ecur) ORDER BY id LIMIT 301"
}

pub(super) fn get_node(
    r: &Reader<'_>,
    node_id: &str,
    edge_cursor: Option<&str>,
    include_inactive: bool,
) -> GResult<Value> {
    let node_id = check_id(node_id)?;
    let ecur = edge_cursor.map(check_id).transpose()?;
    r.read(include_inactive, |s| {
        let extra = vec![
            (":nodeid", text(&node_id)),
            (":ecur", opt_text(ecur.as_deref())),
        ];
        let node = s
            .rows(&node_sql(), extra.clone(), node_json)?
            .into_iter()
            .next()
            .ok_or_else(|| GraphError::api(404, "not_found", "Node not found"))?;
        let rows = s.rows(&node_edges_sql(), extra, edge_json)?;
        let truncated = rows.len() > 300;
        let mut edges: Vec<Value> = rows.into_iter().take(300).collect();
        let mut sizes: Vec<usize> = edges.iter().map(bytes).collect();
        let mut truncated_now = truncated;
        let rest = |t: bool| json!({"node": node, "edges": [], "truncated": t});
        while total_size(&rest(truncated_now), &[&sizes]) > READ_BUDGET && !edges.is_empty() {
            edges.pop();
            sizes.pop();
            truncated_now = true;
        }
        let mut out = Map::new();
        out.insert("node".into(), node);
        let last = edges.last().map(|e| id_of(e).to_owned());
        out.insert("edges".into(), Value::Array(edges));
        out.insert("truncated".into(), truncated_now.into());
        if let (true, Some(l)) = (truncated_now, last) {
            out.insert("nextEdgeCursor".into(), l.into());
        }
        let out = Value::Object(out);
        if bytes(&out) > 75000 {
            return Err(GraphError::api(
                413,
                "node_too_large",
                "Node exceeds read budget",
            ));
        }
        Ok(out)
    })
}

pub(super) fn old_changes_sql(layers: Option<&[String]>) -> String {
    let marked_after = "EXISTS (SELECT 1 FROM graph_node_public mk WHERE mk.project_id={a}.project_id AND mk.node_id={a}.id AND mk.graph_revision>:rev)";
    let edge_filter = |a: &str| format!("{a}.graph_revision>:rev");
    let nodes = format!(
        "g.graph_revision>:rev OR {}",
        marked_after.replace("{a}", "g")
    );
    let base = graph_visibility(
        has_docs(layers),
        &edge_filter("g"),
        &edge_candidates(edge_filter, &nodes, false),
        "",
        false,
    );
    let repo = |t: &str| {
        format!("NOT EXISTS (SELECT 1 FROM graph_{t}_provenance p WHERE p.project_id=g.project_id AND p.id=g.id AND p.revision=g.revision AND json_extract(p.locator,'$.kind')='repo')")
    };
    format!(
        "{base}SELECT 'node' AS kind, g.id AS id, g.revision AS revision, g.graph_revision AS graph_revision, g.lifecycle AS lifecycle
         FROM graph_nodes g JOIN n ON n.id=g.id WHERE g.project_id=:pid AND g.graph_revision>:rev AND (:ctx OR {rn})
         UNION ALL SELECT 'node', g.id, g.revision, mk.graph_revision, g.lifecycle
         FROM graph_nodes g JOIN graph_node_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision JOIN n ON n.id=g.id
         JOIN graph_node_public mk ON mk.project_id=g.project_id AND mk.node_id=g.id
         WHERE g.project_id=:pid AND NOT :ctx AND mk.graph_revision>:rev AND g.graph_revision<=:rev
         UNION ALL SELECT 'edge', g.id, g.revision, g.graph_revision, g.lifecycle
         FROM graph_edges g JOIN n a ON a.id=g.from_id JOIN n b ON b.id=g.to_id JOIN e ON e.id=g.id
         WHERE g.project_id=:pid AND g.graph_revision>:rev AND (:ctx OR {re})
         ORDER BY graph_revision, kind, id, revision LIMIT :lim OFFSET :off",
        rn = repo("node"),
        re = repo("edge"),
    )
}

pub(super) fn changed_since(
    r: &Reader<'_>,
    revision: i64,
    limit: i64,
    cursor: Option<&str>,
    layers: Option<&[String]>,
) -> GResult<Value> {
    bound(revision, 0, i64::MAX)?;
    bound(limit, 1, 300)?;
    let (mut offset, mut head) = (0_i64, None);
    if let Some(c) = cursor {
        let bad = || GraphError::api(400, "invalid_cursor", "Invalid change cursor");
        let (h, o) = c.split_once(':').ok_or_else(bad)?;
        let num = |s: &str| {
            (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse::<i64>().ok())
                .flatten()
        };
        head = Some(num(h).ok_or_else(bad)?);
        offset = num(o).ok_or_else(bad)?;
    }
    r.read(true, |s| {
        if head.is_some_and(|h| h != s.revision) {
            return Err(GraphError::api(
                409,
                "stale_cursor",
                "Graph changed; restart change scan",
            ));
        }
        let rows = s.rows(
            &old_changes_sql(layers),
            vec![
                (":rev", int(revision)),
                (":lim", int(limit + 1)),
                (":off", int(offset)),
            ],
            |r| {
                Ok(json!({
                    "kind": r.get::<_, String>("kind")?,
                    "id": r.get::<_, String>("id")?,
                    "revision": r.get::<_, i64>("revision")?,
                    "graphRevision": r.get::<_, i64>("graph_revision")?,
                    "lifecycle": r.get::<_, String>("lifecycle")?,
                }))
            },
        )?;
        let truncated = rows.len() as i64 > limit;
        let changes: Vec<Value> = rows.into_iter().take(limit as usize).collect();
        let boundary: i64 = if s.ctx {
            s.conn
                .query_row(
                    "SELECT boundary_revision FROM graph_code_retention WHERE project_id=?1",
                    [&s.pid],
                    |r| r.get(0),
                )
                .unwrap_or(0)
        } else {
            0
        };
        let n = changes.len() as i64;
        let mut out = json!({"changes": changes, "head": s.revision, "revision": s.revision, "truncated": truncated});
        if revision < boundary {
            out["retentionGap"] = json!({"boundaryRevision": boundary, "recover": "full_read"});
        }
        if truncated {
            out["nextCursor"] = format!("{}:{}", s.revision, offset + n).into();
        }
        Ok(out)
    })
}

/// `query_graph` as it was.
pub(super) fn query_graph(r: &Reader<'_>, q: &GraphQuery) -> GResult<Value> {
    Ok(r.read(q.include_inactive, |s| old_query(s, q))?.0)
}

fn old_edges(
    s: &Session<'_>,
    ids: &[String],
    relations: Option<&[String]>,
    direction: &str,
    frontier: Option<&[String]>,
    incident: bool,
    include_documents: bool,
) -> GResult<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ends = if incident { "OR" } else { "AND" };
    let filter = |a: &str| {
        format!(
                "({a}.from_id IN (SELECT value FROM json_each(:ids)) {ends} {a}.to_id IN (SELECT value FROM json_each(:ids)))
                 AND (:rels IS NULL OR {a}.type IN (SELECT value FROM json_each(:rels)))
                 AND (:frontier IS NULL OR (:dir<>'in' AND {a}.from_id IN (SELECT value FROM json_each(:frontier)))
                      OR (:dir<>'out' AND {a}.to_id IN (SELECT value FROM json_each(:frontier))))"
            )
    };
    let sql = edge_base(include_documents, filter, "0") + "SELECT * FROM e ORDER BY id LIMIT 601";
    s.rows(
        &sql,
        vec![
            (":ids", list(Some(ids))),
            (":rels", list(relations)),
            (":frontier", list(frontier)),
            (":dir", text(direction)),
        ],
        edge_json,
    )
}

fn old_query(s: &Session<'_>, q: &GraphQuery) -> GResult<(Value, HashSet<String>)> {
    let (default_limit, max_limit, budget) = if q.skeleton {
        (500, SKELETON_LIMIT, SKELETON_BUDGET)
    } else {
        (100, 300, READ_BUDGET)
    };
    let limit = bound(q.limit.unwrap_or(default_limit), 1, max_limit)?;
    if q.skeleton && q.incident_edges {
        return Err(GraphError::api(
            400,
            "invalid_query",
            "skeleton pages carry no edges; page them with the edges read",
        ));
    }
    let depth = bound(q.depth.unwrap_or(0), 0, 2)?;
    let (cursor, cursor_rank) = q.cursor.as_deref().map(split_cursor).unzip();
    let cursor = cursor.map(check_id).transpose()?;
    // Skeleton pages are unranked.
    let cursor_rank = cursor_rank.filter(|_| !q.skeleton).unwrap_or(0);
    let node_id = q.node_id.as_deref().map(check_id).transpose()?;
    let since = q.since.map(|v| bound(v, 0, i64::MAX)).transpose()?;
    let text_q = q.text.as_deref().filter(|t| !t.is_empty());
    if since.is_some() && (text_q.is_some() || depth > 0) {
        return Err(GraphError::api(
            400,
            "invalid_since",
            "since cannot combine with text or depth",
        ));
    }
    let direction = q.direction.as_deref().unwrap_or("both");
    if !["in", "out", "both"].contains(&direction) {
        return Err(GraphError::api(
            400,
            "invalid_direction",
            "Invalid direction",
        ));
    }
    if text_q.is_some_and(|t| t.encode_utf16().count() > 1000) {
        return Err(GraphError::api(400, "invalid_search", "Search too long"));
    }
    let neighbourhood = depth > 0;
    let docs = has_docs(q.layers.as_deref());

    let fts: Option<FtsQuery> = text_q.map(search::build);
    let mut p: Params = vec![
        (":types", list(q.types.as_deref())),
        (":layers", list(q.layers.as_deref())),
        (":statuses", list(q.statuses.as_deref())),
        (":derivs", list(q.derivations.as_deref())),
        (":ckey", opt_text(q.client_key.as_deref())),
        (":ns", opt_text(q.namespace.as_deref())),
        (":nodeid", opt_text(node_id.as_deref())),
        (":cursor", opt_text(cursor.as_deref())),
        (":cdem", int(cursor_rank)),
        (":since", opt_int(since)),
        (":lim", int(limit + 1)),
        (":depth", int(depth)),
        (":dir", text(direction)),
        (":rels", list(q.relations.as_deref())),
        (":text", opt_text(text_q)),
    ];
    if let Some(f) = &fts {
        p.push((
            ":wq",
            match &f.strict {
                Strict::Expr(e) => text(e),
                _ => Sql::Null,
            },
        ));
        p.push((
            ":negs",
            match &f.strict {
                Strict::NegationOnly(e) => text(e),
                _ => Sql::Null,
            },
        ));
        p.push((":aq", opt_text(f.any.as_deref())));
        p.push((":nq", opt_text(f.not.as_deref())));
        p.push((":triq", opt_text(f.tri.as_deref())));
    }
    let filters = |type_col: &str, layer_col: &str, with_ckey: bool| {
        let mut f = format!(
            "{} AND {} AND {} AND {} AND (:ns IS NULL OR namespace=:ns)",
            in_list(type_col, ":types"),
            in_list(layer_col, ":layers"),
            in_list("status", ":statuses"),
            in_list("derivation", ":derivs"),
        );
        if with_ckey {
            f.push_str(" AND (:ckey IS NULL OR client_key=:ckey)");
        }
        f
    };

    // Current nodes come first; skeleton pages (whole-graph views) keep plain id order.
    let ranked = !q.skeleton;
    let sql = if neighbourhood {
        let base = graph_visibility(docs, "1", "1", "", true);
        let seed_text = fts.as_ref().map_or("1".to_owned(), search::strict_match);
        let seed_filters = format!(
            "{} AND (:ckey IS NULL OR client_key=:ckey)",
            filters("type", "layer", false)
        );
        format!(
            "{base}, seed_candidates AS (SELECT id FROM n WHERE (:nodeid IS NOT NULL AND id=:nodeid)
               OR (:nodeid IS NULL AND {seed_text} AND {seed_filters}) ORDER BY {}, id LIMIT 101),
             seeds AS (SELECT id FROM seed_candidates LIMIT 100),
             walk(id, depth) AS (SELECT id, 0 FROM seeds UNION
               SELECT CASE WHEN e.from_id=w.id THEN e.to_id ELSE e.from_id END, w.depth+1
               FROM walk w JOIN e ON ((:dir<>'in' AND e.from_id=w.id) OR (:dir<>'out' AND e.to_id=w.id))
               WHERE w.depth<:depth AND (:rels IS NULL OR e.type IN (SELECT value FROM json_each(:rels))))
             SELECT *, (SELECT count(*) FROM seed_candidates)>100 AS seeds_truncated, {} AS demoted FROM n
             WHERE 1 AND {} AND id IN (SELECT id FROM walk) AND {}
             ORDER BY {}, id LIMIT :lim",
            demoted("n", ranked),
            demoted("n", ranked),
            filters("type", "layer", false),
            after_cursor("n", ranked),
            demoted("n", ranked)
        )
    } else {
        let mut nf = format!(
            "{} AND {} AND {} AND {} AND (:ckey IS NULL OR g.client_key=:ckey) AND (:ns IS NULL OR g.namespace=:ns) AND (:nodeid IS NULL OR g.id=:nodeid)",
            in_list("g.type", ":types"),
            layer_filter("g.type"),
            in_list("g.status", ":statuses"),
            in_list("g.derivation", ":derivs"),
        );
        if text_q.is_none() {
            nf.push_str(&format!(
                " AND {} AND (:since IS NULL OR g.graph_revision>:since)",
                after_cursor("g", ranked)
            ));
        }
        let base = graph_visibility(docs, "1", &nf, "", false);
        match &fts {
            Some(f) => search::ranked_sql(&base, f, cursor.is_some(), &demoted("s", ranked)),
            None => format!(
                "{base}SELECT *, 0 AS seeds_truncated, {} AS demoted FROM n WHERE {} AND (:nodeid IS NULL OR id=:nodeid)
                 AND {} AND (:since IS NULL OR graph_revision>:since) ORDER BY {}, id LIMIT :lim",
                demoted("n", ranked),
                filters("type", "layer", true),
                after_cursor("n", ranked),
                demoted("n", ranked)
            ),
        }
    };

    let mut seeds_truncated = false;
    let mut demoted_ids = HashSet::new();
    let mut rows: Vec<Value> = s.rows(&sql, p, |r| {
        if r.as_ref().column_names().any(|c| c == "seeds_truncated") {
            seeds_truncated |= r.get::<_, i64>("seeds_truncated")? != 0;
        }
        let node = node_json(r)?;
        if r.get::<_, i64>("demoted")? != 0 {
            demoted_ids.insert(id_of(&node).to_owned());
        }
        Ok(node)
    })?;
    let truncated = rows.len() as i64 > limit;
    let row_count = rows.len();
    rows.truncate(limit as usize);
    if q.skeleton {
        rows = rows
            .into_iter()
            .map(|n| project(n, &SKELETON_NODE_KEYS))
            .collect();
    }
    let mut nodes = rows;
    let frontier = node_id
        .as_ref()
        .filter(|_| depth == 0)
        .map(|n| vec![n.clone()]);
    let notice = seeds_truncated.then_some("Search seed limit reached; narrow the query.");
    let mut incomplete: Option<String> = None;
    let rest = |t: bool, incomplete: Option<&str>| {
        let mut m = json!({"nodes": [], "edges": [], "revision": s.revision, "readContext": s.ctx, "truncated": t});
        if let Some(n) = notice {
            m["notice"] = n.into();
        }
        if let Some(id) = incomplete {
            m["incompleteEdges"] = json!([id]);
        }
        m
    };
    let mut truncated_now = truncated || seeds_truncated;
    let mut nsz: Vec<usize> = nodes.iter().map(bytes).collect();
    let mut all = Vec::new();
    if !q.skeleton {
        // Incident reads cut nodes before edges, so the edge cap applies only to nodes on the page.
        while q.incident_edges && nodes.len() > 1 && total_size(&rest(true, None), &[&nsz]) > budget
        {
            truncated_now = true;
            nodes.pop();
            nsz.pop();
        }
        loop {
            let ids: Vec<String> = nodes.iter().map(|n| id_of(n).to_owned()).collect();
            all = old_edges(
                s,
                &ids,
                q.relations.as_deref(),
                direction,
                frontier.as_deref(),
                q.incident_edges,
                docs,
            )?;
            if !q.incident_edges || all.len() <= 600 || nodes.len() <= 1 {
                break;
            }
            truncated_now = true;
            nodes.truncate(nodes.len() / 2);
            nsz.truncate(nodes.len());
        }
    }
    if all.len() > 600 {
        truncated_now = true;
        if q.incident_edges {
            incomplete = nodes.first().map(|n| id_of(n).to_owned());
        }
    }
    let mut edges: Vec<Value> = all.into_iter().take(600).collect();
    let mut esz: Vec<usize> = edges.iter().map(bytes).collect();
    while total_size(&rest(truncated_now, incomplete.as_deref()), &[&nsz, &esz]) > budget
        && (!edges.is_empty() || !nodes.is_empty())
    {
        truncated_now = true;
        if q.incident_edges && nodes.len() > 1 {
            nodes.pop();
            nsz.pop();
            let kept: std::collections::HashSet<&str> = nodes.iter().map(id_of).collect();
            let keep: Vec<bool> = edges
                .iter()
                .map(|e| on_page(&kept, e, q.incident_edges))
                .collect();
            let mut it = keep.iter();
            edges.retain(|_| *it.next().unwrap_or(&false));
            let mut it = keep.iter();
            esz.retain(|_| *it.next().unwrap_or(&false));
        } else if !edges.is_empty() {
            edges.pop();
            esz.pop();
            if q.incident_edges {
                incomplete = nodes.first().map(|n| id_of(n).to_owned());
            }
        } else {
            nodes.pop();
            nsz.pop();
        }
    }
    if nodes.is_empty() && row_count > 0 {
        return Err(GraphError::api(
            413,
            "node_too_large",
            "Node exceeds read budget",
        ));
    }
    let kept: std::collections::HashSet<&str> = nodes.iter().map(id_of).collect();
    edges.retain(|e| on_page(&kept, e, q.incident_edges));
    let next = (truncated_now && !nodes.is_empty()).then(|| {
        let last = id_of(&nodes[row_count.min(nodes.len()).min(limit as usize) - 1]);
        if demoted_ids.contains(last) {
            demoted_cursor(last)
        } else {
            last.to_owned()
        }
    });
    let mut out = rest(truncated_now, incomplete.as_deref());
    out["nodes"] = Value::Array(nodes);
    out["edges"] = Value::Array(edges);
    if let Some(n) = next {
        out["nextCursor"] = n.into();
    }
    Ok((out, demoted_ids))
}

// ───────────── the generated graph ─────────────

pub(super) const PID: &str = "00000000-0000-7000-8000-0000000000aa";

pub(super) fn id(salt: u64, n: usize) -> String {
    crate::graph::test_seed::seed_id(salt, n)
}

const WORDS: &[&str] = &[
    "cache",
    "reader",
    "window",
    "layout",
    "cursor",
    "revision",
    "stroke",
    "notebook",
    "import",
    "export",
    "token",
    "session",
    "budget",
    "render",
    "socket",
    "replay",
    "schema",
    "index",
    "commit",
    "branch",
    "picture",
    "thumbnail",
    "search",
    "archive",
    "restore",
    "publish",
    "project",
    "owner",
    "agent",
    "review",
    "handoff",
    "milestone",
    "latency",
    "memory",
];

fn sentence(rng: &mut Rng, n: usize) -> String {
    (0..n)
        .map(|_| rng.pick(WORDS))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) const KNOWLEDGE: usize = 3000;
pub(super) const CODE: usize = 27000;
pub(super) const HEAD: i64 = 2000;
/// Node 0 (salt 1) has no edge, node 1 has 50, node 2 is the hub.
pub(super) const HUB_EDGES: usize = 2000;

/// 3,000 knowledge and 27,000 code nodes, 60,000 edges, 20 revisions of every tenth of three.
pub(super) fn big(path: &std::path::Path) -> Db {
    generated(path, KNOWLEDGE, CODE, 60_000, HUB_EDGES)
}

fn generated(
    path: &std::path::Path,
    knowledge: usize,
    code_nodes: usize,
    edges: usize,
    hub: usize,
) -> Db {
    let db = Db::open(path).unwrap();
    migrate(&db).unwrap();
    db.write(|c| {
        c.execute("INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?1)", [PID])?;
        c.execute("INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES(?1,'seed',?1,'seed','{}',1)", [PID])?;
        let mut rng = Rng::new(11);
        let mut node = c.prepare("INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,client_key,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
            VALUES(?1,?2,?3,?4,?5,?6,'[]','seed',NULL,'{}','extracted',?8,?1,'seed',?7)")?;
        let mut prov = c.prepare("INSERT INTO graph_node_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,?3,0,?4)")?;
        let mut head = c.prepare("INSERT INTO graph_node_heads(project_id,id,revision) VALUES(?1,?2,?3)")?;
        let mut mark = c.prepare("INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,set_at,graph_revision) VALUES(?1,?2,'human',?1,'2026-01-01T00:00:00.000Z',?3)")?;
        let types = ["claim", "decision", "task", "question", "source", "open_issue", "status_update"];
        for i in 0..knowledge + code_nodes {
            let code = i >= knowledge;
            let nid = id(1, i);
            // Some nodes are superseded, some were never published.
            let revisions: i64 = if i % 10 < 3 { 20 } else { 1 };
            let ty = if code { "symbol" } else { types[i % types.len()] };
            for r in 1..=revisions {
                // Revisions of one node are 100 graph revisions apart.
                let at = if revisions == 1 { 1 + (i as i64 % HEAD) } else { 1 + (i as i64 % 100) + (r - 1) * 100 };
                let mut title = if code { crate::graph::test_seed::code_title(&mut rng) } else { format!("{} {i}", sentence(&mut rng, 7)) };
                if i % 1000 == 1 {
                    title.push_str(" quetzal");
                }
                let body = if code { sentence(&mut rng, 20) } else { sentence(&mut rng, 80) };
                let lifecycle = if i % 17 == 5 && r == revisions { "superseded" } else { "active" };
                node.execute(params![PID, nid, r, ty, title, body, at, lifecycle])?;
                let locator = if code { r#"{"kind":"repo","path":"src/a.rs"}"# } else { r#"{"kind":"url","ref":"https://example.org/x"}"# };
                prov.execute(params![PID, nid, r, locator])?;
            }
            head.execute(params![PID, nid, revisions])?;
            if !code && i % 2 == 0 {
                mark.execute(params![PID, nid, 1 + (i as i64 % HEAD)])?;
            }
        }
        let mut edge = c.prepare("INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
            VALUES(?1,?2,1,'depends_on',?3,?4,'{}','extracted','active',?1,'seed',?5)")?;
        let mut ehead = c.prepare("INSERT INTO graph_edge_heads(project_id,id,revision) VALUES(?1,?2,1)")?;
        let n = knowledge + code_nodes;
        for i in 0..edges {
            // Nodes 0, 1 and 2 take only the edges meant for them.
            let other = |rng: &mut Rng| 3 + rng.next() as usize % (n - 3);
            let from = match i {
                _ if i < 50 => 1,
                _ if i < 50 + hub => 2,
                _ => other(&mut rng),
            };
            let to = other(&mut rng);
            let eid = id(2, i);
            edge.execute(params![PID, eid, id(1, from), id(1, to), 1 + (i as i64 % HEAD)])?;
            ehead.execute(params![PID, eid])?;
        }
        c.execute("INSERT INTO graph_sequences(project_id,revision) VALUES(?1,?2)", params![PID, HEAD])?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();
    db
}

fn plan(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    for i in 1..=stmt.parameter_count() {
        stmt.raw_bind_parameter(i, "x").unwrap();
    }
    let mut rows = stmt.raw_query();
    let mut plan = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        plan.push(row.get::<_, String>(3).unwrap());
    }
    plan
}

type Read<'a> = Box<dyn Fn(&Reader<'_>) -> GResult<Value> + 'a>;

fn text_query(t: &str) -> GraphQuery {
    GraphQuery {
        text: Some(t.into()),
        layers: None,
        ..Default::default()
    }
}

fn since_query() -> GraphQuery {
    GraphQuery {
        since: Some(HEAD),
        limit: Some(1),
        ..Default::default()
    }
}

fn skeleton_query() -> GraphQuery {
    GraphQuery {
        skeleton: true,
        limit: Some(SKELETON_LIMIT),
        ..Default::default()
    }
}

/// `(name, old, new)` of every timed read.
fn reads<'a>() -> Vec<(&'static str, Read<'a>, Read<'a>)> {
    let node = |name, n: usize| -> (&'static str, Read<'a>, Read<'a>) {
        (
            name,
            Box::new(move |r| get_node(r, &id(1, n), None, false)),
            Box::new(move |r| r.get_node(&id(1, n), None, false)),
        )
    };
    let since = |name,
                 rev: i64,
                 limit,
                 cursor: Option<&'static str>|
     -> (&'static str, Read<'a>, Read<'a>) {
        (
            name,
            Box::new(move |r| changed_since(r, rev, limit, cursor, None)),
            Box::new(move |r| r.changed_since(rev, limit, cursor, None)),
        )
    };
    let query = |name, q: fn() -> GraphQuery| -> (&'static str, Read<'a>, Read<'a>) {
        (
            name,
            Box::new(move |r| query_graph(r, &q())),
            Box::new(move |r| r.query_graph(&q())),
        )
    };
    vec![
        node("get_node 0 edges", 0),
        node("get_node 50 edges", 1),
        node("get_node hub", 2),
        since("changed_since last 6", HEAD - 6, 100, None),
        since("changed_since last 86", HEAD - 86, 100, None),
        since("changed_since last 786", HEAD - 786, 100, None),
        since("changed_since from 0, limit 1", 0, 1, None),
        since("changed_since deep page", 0, 100, Some("2000:200000")),
        (
            "changed_since deep page, own cursor",
            Box::new(|r| changed_since(r, 0, 100, Some("2000:200000"), None)),
            {
                let cursor = std::cell::OnceCell::new();
                Box::new(move |r: &Reader<'_>| {
                    let cursor = cursor.get_or_init(|| {
                        let before = r.changed_since(0, 1, Some("2000:199999"), None).unwrap();
                        keyed_cursor(HEAD, 200_000, &before["changes"][0])
                    });
                    r.changed_since(0, 100, Some(cursor), None)
                })
            },
        ),
        query("since-check", since_query),
        query("text rare", || text_query("quetzal")),
        query("text common", || text_query("cache")),
        query("skeleton page", skeleton_query),
    ]
}

fn ms(r: &Reader<'_>, f: &Read<'_>) -> f64 {
    let start = Instant::now();
    f(r).unwrap();
    start.elapsed().as_secs_f64() * 1e3
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// `READS_PERF=old` or `new` times one side only; by default they run interleaved, 5 pairs.
/// `READS_ONLY` picks reads by name. The old deep page does not finish in minutes.
#[test]
#[ignore = "timing report, run with --release --ignored --nocapture"]
fn timing() {
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let db = big(&dir.path().join("perf.db"));
    println!("seeded in {:.0}s", start.elapsed().as_secs_f64());
    let conn = db.writer();
    let reader = Reader::new(&conn, PID, true).unwrap();
    let side = std::env::var("READS_PERF").unwrap_or_default();
    let only = std::env::var("READS_ONLY").unwrap_or_default();
    let reps = std::env::var("READS_REPS").map_or(5, |v| v.parse().unwrap());
    for (name, old, new) in reads()
        .into_iter()
        .filter(|r| only.split(',').any(|o| r.0.contains(o)))
    {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for _ in 0..reps {
            if side != "new" {
                a.push(ms(&reader, &old));
            }
            if side != "old" {
                b.push(ms(&reader, &new));
            }
        }
        match side.as_str() {
            "old" => println!("RESULT {name}: old={:.2}ms", median(a)),
            "new" => println!("RESULT {name}: new={:.2}ms", median(b)),
            _ => {
                assert_eq!(old(&reader).unwrap(), new(&reader).unwrap(), "{name}");
                println!(
                    "RESULT {name}: old={:.2}ms new={:.2}ms",
                    median(a),
                    median(b)
                );
            }
        }
    }
}

/// `EXPLAIN QUERY PLAN` of the old statements.
#[test]
#[ignore = "report"]
fn plans() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("plan.db")).unwrap();
    migrate(&db).unwrap();
    let conn = db.writer();
    for (name, sql) in [
        ("get_node node", node_sql()),
        ("get_node edges", node_edges_sql()),
        ("changed_since", old_changes_sql(None)),
    ] {
        println!("PLAN {name}");
        for step in plan(&conn, &sql) {
            println!("  {step}");
        }
    }
}

// ───────────── old == new ─────────────

/// Every kind of row the visibility rules tell apart, with ties on graph_revision.
fn adversarial() -> Db {
    let db = Db::open_in_memory().unwrap();
    migrate(&db).unwrap();
    db.write(|c| {
        c.execute("INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?1)", [PID])?;
        c.execute("INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES(?1,'seed',?1,'seed','{}',1)", [PID])?;
        // (node, type, revisions as (graph_revision, lifecycle, repo provenance), public since)
        type Rev = (i64, &'static str, bool);
        const A: &str = "active";
        const OFF: &str = "superseded";
        let nodes: [(usize, &str, &[Rev], Option<i64>); 13] = [
            (0, "claim", &[(1, A, false)], Some(1)),
            (1, "claim", &[(2, A, false), (5, A, false)], Some(5)),
            (2, "decision", &[(3, A, false)], None),
            // Published later: mark after the revision a reader last saw, node before it.
            (3, "task", &[(1, A, false)], Some(9)),
            (4, "claim", &[(4, A, true)], Some(4)),
            (5, "claim", &[(2, A, true), (6, A, false)], Some(6)),
            (6, "claim", &[(2, OFF, false), (6, A, false)], Some(6)),
            (7, "claim", &[(2, A, false), (7, OFF, false)], Some(7)),
            (8, "symbol", &[(5, A, true)], None),
            (9, "document_page", &[(8, A, false)], Some(8)),
            (10, "document_page", &[(8, A, false)], Some(8)),
            (11, "claim", &[(5, A, false)], Some(5)),
            (12, "claim", &[(5, A, false)], Some(5)),
        ];
        let repo = |yes: bool| if yes { r#"{"kind":"repo"}"# } else { r#"{"kind":"url"}"# };
        for (n, ty, revisions, public) in nodes {
            let nid = id(1, n);
            let body = match n {
                9 => format!("cache [[cite:{}]]", id(1, 0)),
                10 => format!("cache [[cite:{}]]", id(1, 2)),
                _ => format!("cache reader {n}"),
            };
            for (i, (at, lifecycle, is_repo)) in revisions.iter().enumerate() {
                c.execute("INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
                    VALUES(?1,?2,?3,?4,?5,?6,'[]','seed','{}','extracted',?7,?1,'seed',?8)",
                    params![PID, nid, i as i64 + 1, ty, format!("node {n} quetzal"), body, lifecycle, at])?;
                c.execute("INSERT INTO graph_node_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,?3,0,?4)",
                    params![PID, nid, i as i64 + 1, repo(*is_repo)])?;
            }
            c.execute("INSERT INTO graph_node_heads(project_id,id,revision) VALUES(?1,?2,?3)", params![PID, nid, revisions.len() as i64])?;
            if let Some(at) = public {
                c.execute("INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,set_at,graph_revision) VALUES(?1,?2,'human',?1,'2026-01-01T00:00:00.000Z',?3)", params![PID, nid, at])?;
            }
        }
        // (edge, from, to, revisions as (graph_revision, lifecycle, repo provenance, namespace))
        type ERev = (i64, &'static str, bool, &'static str);
        let edges: [(usize, usize, usize, &[ERev]); 12] = [
            (0, 0, 1, &[(5, A, false, "a")]),
            (1, 0, 2, &[(5, A, false, "a")]),
            (2, 0, 7, &[(5, A, false, "a")]),
            (3, 0, 3, &[(2, A, false, "a")]),
            (4, 1, 0, &[(2, A, true, "a"), (6, A, false, "b")]),
            (5, 0, 4, &[(6, A, false, "a")]),
            (6, 6, 0, &[(3, A, false, "a"), (8, OFF, false, "a")]),
            (7, 0, 0, &[(5, A, false, "a")]),
            (8, 0, 9, &[(8, A, false, "a")]),
            (9, 10, 0, &[(8, A, false, "a")]),
            (10, 11, 12, &[(5, A, true, "a")]),
            (11, 12, 11, &[(1, A, false, "a")]),
        ];
        for (e, from, to, revisions) in edges {
            let eid = id(2, e);
            for (i, (at, lifecycle, is_repo, ns)) in revisions.iter().enumerate() {
                c.execute("INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
                    VALUES(?1,?2,?3,'supports',?4,?5,?6,'extracted',?7,?1,'seed',?8)",
                    params![PID, eid, i as i64 + 1, id(1, from), id(1, to), format!("{{\"contextNamespace\":\"{ns}\"}}"), lifecycle, at])?;
                c.execute("INSERT INTO graph_edge_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,?3,0,?4)",
                    params![PID, eid, i as i64 + 1, repo(*is_repo)])?;
            }
            c.execute("INSERT INTO graph_edge_heads(project_id,id,revision) VALUES(?1,?2,?3)", params![PID, eid, revisions.len() as i64])?;
        }
        c.execute("INSERT INTO graph_sequences(project_id,revision) VALUES(?1,10)", [PID])?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();
    db
}

fn outcome(r: GResult<Value>) -> Result<Value, String> {
    r.map_err(|e| e.to_string())
}

/// The nodes of a graph to ask about: all of a small one, a spread of a larger one, one missing.
fn sample(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT id FROM graph_node_heads WHERE project_id=?1 ORDER BY id")
        .unwrap();
    let all: Vec<String> = stmt
        .query_map([PID], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let step = (all.len() / 40).max(1);
    let mut ids: Vec<String> = all
        .iter()
        .take(3)
        .chain(all.iter().step_by(step))
        .cloned()
        .collect();
    ids.push(id(9, 9));
    ids
}

fn same_nodes(r: &Reader<'_>, ids: &[String]) {
    for node in ids {
        for inc in [false, true] {
            for cursor in [None, Some(id(2, 3)), Some(id(2, 40))] {
                let c = cursor.as_deref();
                assert_eq!(
                    outcome(r.get_node(node, c, inc)),
                    outcome(get_node(r, node, c, inc)),
                    "{node} {c:?} {inc} ctx={}",
                    r.ctx
                );
            }
        }
    }
}

/// Pages from the new read and from the old one, each following its own cursor.
fn walk(
    new: impl Fn(Option<&str>) -> GResult<Value>,
    old: impl Fn(Option<&str>) -> GResult<Value>,
    what: &str,
) -> usize {
    let (mut a, mut b) = (None::<String>, None::<String>);
    for pages in 1..10_000 {
        let mut x = outcome(new(a.as_deref()));
        let mut y = outcome(old(b.as_deref()));
        let take = |v: &mut Result<Value, String>| {
            let c = v
                .as_mut()
                .ok()
                .and_then(|v| v.as_object_mut())
                .and_then(|m| m.remove("nextCursor"));
            c.and_then(|c| c.as_str().map(str::to_owned))
        };
        (a, b) = (take(&mut x), take(&mut y));
        assert_eq!(x, y, "{what} page {pages}");
        assert_eq!(a.is_some(), b.is_some(), "{what} page {pages}");
        if a.is_none() {
            return pages;
        }
    }
    panic!("{what}: the walk does not end");
}

/// `(group, groups)` takes every `groups`-th revision of the list, starting at `group`.
fn same_changes(r: &Reader<'_>, head: i64, stride: usize, (group, groups): (usize, usize)) {
    // A change feed holds inactive revisions, so both refuse a reader without project context.
    if !r.ctx {
        assert_eq!(
            outcome(r.changed_since(0, 1, None, None)),
            outcome(changed_since(r, 0, 1, None, None))
        );
        assert!(r.changed_since(0, 1, None, None).is_err());
        return;
    }
    let docs = vec!["documents".to_owned()];
    for rev in [0, 1, 5, head - 3, head - 1, head, head + 1, i64::MAX]
        .into_iter()
        .skip(group)
        .step_by(groups)
        .filter(|r| *r >= 0)
    {
        for layers in [None, Some(docs.as_slice())] {
            let what = format!("rev={rev} layers={layers:?} ctx={}", r.ctx);
            for limit in [1, 2, 300] {
                if limit < 300 && stride > 1 && rev < head - 3 {
                    continue;
                }
                walk(
                    |c| r.changed_since(rev, limit, c, layers),
                    |c| changed_since(r, rev, limit, c, layers),
                    &what,
                );
            }
            // Every position: the old cursor, and the one that names the change before it.
            let mut all: Vec<Value> = Vec::new();
            let mut cursor = None::<String>;
            loop {
                let page = changed_since(r, rev, 300, cursor.as_deref(), layers).unwrap();
                all.extend(page["changes"].as_array().unwrap().clone());
                cursor = page["nextCursor"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
            let at = changed_since(r, rev, 1, None, layers).unwrap()["head"]
                .as_i64()
                .unwrap();
            for offset in (0..=all.len()).step_by(stride) {
                let old_cursor = format!("{at}:{offset}");
                let want = changed_since(r, rev, 2, Some(&old_cursor), layers).unwrap();
                let got = r.changed_since(rev, 2, Some(&old_cursor), layers).unwrap();
                assert_eq!(got["changes"], want["changes"], "{what} {old_cursor}");
                if offset == 0 {
                    continue;
                }
                let keyed = keyed_cursor(at, offset as i64, &all[offset - 1]);
                let got = r.changed_since(rev, 2, Some(&keyed), layers).unwrap();
                assert_eq!(got["changes"], want["changes"], "{what} {keyed}");
                assert_eq!(got["truncated"], want["truncated"], "{what} {keyed}");
            }
        }
    }
}

fn same_queries(r: &Reader<'_>, head: i64, ids: &[String]) {
    let q = GraphQuery::default;
    let mut queries = vec![q()];
    for since in [0, 1, 5, head - 1, head, head + 1]
        .into_iter()
        .filter(|s| *s >= 0)
    {
        queries.push(GraphQuery {
            since: Some(since),
            ..q()
        });
        queries.push(GraphQuery {
            since: Some(since),
            skeleton: true,
            ..q()
        });
    }
    for layers in [
        None,
        Some(vec!["documents".to_owned()]),
        Some(vec!["research".to_owned()]),
    ] {
        queries.push(GraphQuery {
            skeleton: true,
            layers: layers.clone(),
            ..q()
        });
        queries.push(GraphQuery { layers, ..q() });
    }
    queries.push(GraphQuery {
        skeleton: true,
        types: Some(vec!["claim".into()]),
        ..q()
    });
    queries.push(GraphQuery {
        skeleton: true,
        include_inactive: true,
        ..q()
    });
    queries.push(GraphQuery {
        include_inactive: true,
        incident_edges: true,
        ..q()
    });
    for t in ["quetzal", "cache", "cache reader", "-cache", "ca"] {
        queries.push(GraphQuery {
            text: Some(t.into()),
            ..q()
        });
        queries.push(GraphQuery {
            text: Some(t.into()),
            incident_edges: true,
            ..q()
        });
    }
    for node in ids.iter().take(6).chain(ids.last()) {
        for depth in [0, 1, 2] {
            for direction in ["in", "out", "both"] {
                queries.push(GraphQuery {
                    node_id: Some(node.clone()),
                    depth: Some(depth),
                    direction: Some(direction.into()),
                    ..q()
                });
            }
        }
        queries.push(GraphQuery {
            node_id: Some(node.clone()),
            depth: Some(1),
            relations: Some(vec!["supports".into()]),
            incident_edges: true,
            ..q()
        });
        queries.push(GraphQuery {
            node_id: Some(node.clone()),
            skeleton: true,
            ..q()
        });
    }
    for query in queries {
        let limits: &[Option<i64>] = if ids.len() > 20 {
            &[None, Some(300)]
        } else {
            &[Some(1), Some(2), Some(300)]
        };
        for &limit in limits {
            walk(
                |c| {
                    r.query_graph(&GraphQuery {
                        limit,
                        cursor: c.map(str::to_owned),
                        ..query.clone()
                    })
                },
                |c| {
                    query_graph(
                        r,
                        &GraphQuery {
                            limit,
                            cursor: c.map(str::to_owned),
                            ..query.clone()
                        },
                    )
                },
                &format!("{query:?} limit={limit:?} ctx={}", r.ctx),
            );
        }
    }
}

/// `edges_among`, behind query pages and view pages, against the statement it replaced.
fn same_edges(r: &Reader<'_>, ids: &[String]) {
    let lists: Vec<Vec<String>> = vec![
        vec![],
        ids.to_vec(),
        ids.iter().step_by(2).cloned().collect(),
        ids.iter()
            .take(3)
            .chain(ids.iter().take(3))
            .cloned()
            .collect(),
    ];
    for inc in [false, true] {
        if inc && !r.ctx {
            continue;
        }
        r.read(inc, |s| {
            for list in &lists {
                for rels in [None, Some(vec!["supports".to_owned()]), Some(vec![])] {
                    for frontier in [None, Some(list.iter().take(2).cloned().collect::<Vec<_>>())] {
                        for direction in ["in", "out", "both"] {
                            for (incident, docs) in
                                [(false, false), (false, true), (true, false), (true, true)]
                            {
                                let (rels, front) = (rels.as_deref(), frontier.as_deref());
                                assert_eq!(
                                    s.edges(list, rels, direction, front, incident, docs)?,
                                    old_edges(s, list, rels, direction, front, incident, docs)?,
                                    "{list:?} {rels:?} {front:?} {direction} {incident} {docs}"
                                );
                            }
                        }
                    }
                }
            }
            Ok(())
        })
        .unwrap();
    }
}

/// Runs one comparison on `db`, with and without project context.
fn same(db: &Db, compare: impl Fn(&Reader<'_>, &[String])) {
    let conn = db.writer();
    let ids = sample(&conn);
    for ctx in [true, false] {
        compare(&Reader::new(&conn, PID, ctx).unwrap(), &ids);
    }
}

/// One test for each comparison, so that the slow ones run side by side.
macro_rules! old_and_new_reads_agree {
    // One list of names makes both the tests and the number of groups, so none can be left out.
    (@changes $db:expr, $head:expr, $stride:expr; $($test:ident)*) => {
        #[allow(non_camel_case_types)]
        enum Group {
            $($test),*
        }
        const GROUPS: usize = [$(Group::$test),*].len();

        $(
            #[test]
            fn $test() {
                let group = (Group::$test as usize, GROUPS);
                same(&$db, |r, _| same_changes(r, $head, $stride, group));
            }
        )*
    };
    ($on:ident, $db:expr, $head:expr, $stride:expr) => {
        mod $on {
            use super::*;

            #[test]
            fn nodes() {
                same(&$db, same_nodes);
            }

            // The revisions of the change feed, shared out to keep each test short.
            old_and_new_reads_agree!(@changes $db, $head, $stride; changes_a changes_b changes_c);

            #[test]
            fn queries() {
                same(&$db, |r, ids| same_queries(r, $head, ids));
            }

            #[test]
            fn edges() {
                same(&$db, same_edges);
            }
        }
    };
}

old_and_new_reads_agree!(
    old_and_new_reads_agree_on_every_kind_of_row,
    adversarial(),
    10,
    1
);
old_and_new_reads_agree!(
    old_and_new_reads_agree_on_a_generated_graph,
    generated(
        &tempfile::tempdir().unwrap().path().join("g.db"),
        40,
        160,
        450,
        80
    ),
    HEAD,
    101
);

#[test]
fn old_and_new_reads_agree_on_an_empty_graph() {
    let db = Db::open_in_memory().unwrap();
    migrate(&db).unwrap();
    db.writer()
        .execute(
            "INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?1)",
            [PID],
        )
        .unwrap();
    same(&db, |r, ids| {
        same_nodes(r, ids);
        same_changes(r, 2, 1, (0, 1));
        same_queries(r, 2, ids);
        same_edges(r, ids);
    });
}

#[test]
fn a_change_cursor_is_checked_and_never_panics() {
    let db = adversarial();
    let conn = db.writer();
    let r = Reader::new(&conn, PID, true).unwrap();
    let node = id(1, 0);
    for bad in [
        "10:1:5:node:nope:1".to_owned(),
        format!("10:1:5:leaf:{node}:1"),
        format!("10:1:-5:node:{node}:1"),
        format!("10:-1:5:node:{node}:1"),
        format!("10:1:5:node:{node}:1:2"),
        format!("10:1:5:node:{node}"),
        "10".to_owned(),
    ] {
        let e = r.changed_since(0, 2, Some(&bad), None).unwrap_err();
        assert!(
            matches!(
                e,
                GraphError::Api {
                    status: 400,
                    code: "invalid_cursor",
                    ..
                }
            ),
            "{bad}: {e}"
        );
    }
    // A cursor of another scan answers something or an error.
    let docs = vec!["documents".to_owned()];
    for cursor in [
        format!("10:{}:5:node:{node}:1", i64::MAX),
        format!("10:{}", i64::MAX),
        format!("10:3:{}:edge:{node}:{}", i64::MAX, i64::MAX),
    ] {
        for rev in [0, 9, i64::MAX] {
            let _ = r.changed_since(rev, 300, Some(&cursor), Some(&docs));
        }
    }
}

#[test]
fn a_change_cursor_names_its_change_only_far_into_the_list() {
    let change = json!({"kind": "node", "id": id(1, 0), "revision": 2, "graphRevision": 7});
    assert_eq!(
        change_cursor_after(10, KEYED_AFTER, Some(&change)),
        format!("10:{KEYED_AFTER}")
    );
    assert_eq!(
        change_cursor_after(10, 501, Some(&change)),
        format!("10:501:7:node:{}:2", id(1, 0))
    );
    assert_eq!(change_cursor_after(10, 501, None), "10:501");
}

#[test]
fn the_new_statements_seek() {
    let db = Db::open_in_memory().unwrap();
    migrate(&db).unwrap();
    let conn = db.writer();
    let check = |sql: String, seeks: &[&str]| {
        let plan = plan(&conn, &sql);
        for seek in seeks {
            assert!(
                plan.iter().any(|s| s.contains(seek)),
                "no {seek}: {plan:#?}"
            );
        }
        // A scan of a list or of the caller's ids is fine; a table walked whole is not.
        for step in &plan {
            assert!(
                !(step.contains("graph_nodes_type")
                    || step.starts_with("MATERIALIZE n") && seeks.len() > 1
                    || step.contains("graph_nodes_") && step.ends_with("(project_id=?)")),
                "{step}: {plan:#?}"
            );
        }
    };
    check(
        node_edge_ids_sql(),
        &[
            "graph_edges_from (project_id=? AND from_id=?)",
            "graph_edges_to (project_id=? AND to_id=?)",
        ],
    );
    check(
        edges_by_id(true) + "SELECT * FROM e",
        &["sqlite_autoindex_graph_node_heads_1 (project_id=? AND id=?)"],
    );
    check(
        changes_sql(true, true),
        &[
            "graph_nodes_changed (project_id=? AND graph_revision>?)",
            "graph_edges_changed (project_id=? AND graph_revision>?)",
        ],
    );
    check(
        skeleton_sql(true, "1"),
        &["sqlite_autoindex_graph_node_heads_1 (project_id=? AND id>?)"],
    );
    check(
        WRITTEN_SINCE.to_owned(),
        &["graph_nodes_changed (project_id=? AND graph_revision>?)"],
    );
}
