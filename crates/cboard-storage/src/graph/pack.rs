//! Reads behind `graph_pack` and `impacted_tests`.

use super::read::{dead_end as tagged, demoted, GraphQuery, Reader, Session};
use super::visibility::graph_visibility;
use super::*;
use cboard_core::graph::dead_end;
use cboard_core::graph::impact::impacted;
use cboard_core::graph::pack::{
    pack, PackEdge, PackNode, MAX_HOPS, MAX_TOKEN_BUDGET, MIN_TOKEN_BUDGET,
};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Most nodes read around one target.
const NEIGHBOURS: usize = 100;
/// Most nodes one repo path or symbol title resolves to.
const MAX_TARGETS: usize = 10;
/// Most dead ends added for one repo path.
const MAX_DEAD_ENDS: usize = 10;

fn text_of(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_owned()
}

/// The first repo provenance path.
fn repo_path(provenance: &Value) -> Option<String> {
    provenance
        .as_array()?
        .iter()
        .find(|p| p["kind"] == "repo")
        .and_then(|p| p["path"].as_str())
        .map(str::to_owned)
}

fn pack_node(v: &Value, demoted: bool, distance: u8) -> PackNode {
    PackNode {
        id: text_of(v, "id"),
        node_type: text_of(v, "type"),
        title: text_of(v, "title"),
        status: v["status"].as_str().map(str::to_owned),
        path: repo_path(&v["provenance"]),
        dead_end: v["properties"]
            .as_object()
            .and_then(|p| dead_end::parse(p).ok().flatten()),
        body: text_of(v, "body"),
        demoted,
        distance,
    }
}

/// A node with its demoted flag and hops from the nearest target.
type Near = (Value, bool, u8);

/// The targets and what lies within [`MAX_HOPS`] of them, in pack order. INV: hops are measured
/// before the [`NEIGHBOURS`] cut, so a farther node never displaces a nearer one of its rank; the
/// flag is true when the cut dropped a node.
fn neighbourhood(s: &Session<'_>, seeds: &[String]) -> GResult<(Vec<Near>, bool)> {
    let sql = graph_visibility(false, "1", "1", "", true)
        + &format!(
            ", walk(id, depth) AS (SELECT value, 0 FROM json_each(:seeds) UNION
               SELECT CASE WHEN e.from_id=w.id THEN e.to_id ELSE e.from_id END, w.depth+1
               FROM walk w JOIN e ON (e.from_id=w.id OR e.to_id=w.id) WHERE w.depth<{MAX_HOPS}),
             near AS (SELECT id, min(depth) AS distance FROM walk GROUP BY id)
             SELECT n.*, near.distance AS distance, {} AS demoted FROM n JOIN near ON near.id=n.id
             ORDER BY near.distance>0, demoted, near.distance, n.id LIMIT {}",
            demoted("n", true),
            NEIGHBOURS + 1
        );
    let seeds = list(Some(seeds));
    let mut found = s.rows(&sql, vec![(":seeds", seeds)], |r| {
        Ok((
            node_json(r)?,
            r.get::<_, i64>("demoted")? != 0,
            r.get::<_, u8>("distance")?,
        ))
    })?;
    let cut = found.len() > NEIGHBOURS;
    found.truncate(NEIGHBOURS);
    Ok((found, cut))
}

/// Visible nodes matching `filter` (over alias `g`, parameter `:q`), with their demoted flag;
/// one more than [`MAX_TARGETS`] when there are more.
fn matching(s: &Session<'_>, filter: &str, q: &str) -> GResult<Vec<(Value, bool)>> {
    let sql = graph_visibility(true, "0", filter, "", false)
        + &format!(
            "SELECT *, {} AS demoted FROM n ORDER BY demoted, id LIMIT {}",
            demoted("n", true),
            MAX_TARGETS + 1
        );
    s.rows(&sql, vec![(":q", text(q))], |r| {
        Ok((node_json(r)?, r.get::<_, i64>("demoted")? != 0))
    })
}

/// Visible dead ends tagged with the file of `target` (a path or `path#symbol`; a file name may hold
/// `#` too), newest first; one more than [`MAX_DEAD_ENDS`] when there are more.
fn dead_ends(s: &Session<'_>, target: &str) -> GResult<Vec<Value>> {
    let file = target.split('#').next().unwrap_or(target);
    let filter = format!("{} OR {}", tagged("g", ":q"), tagged("g", ":file"));
    let sql = graph_visibility(false, "0", &filter, "", false)
        + &format!(
            "SELECT * FROM n ORDER BY id DESC LIMIT {}",
            MAX_DEAD_ENDS + 1
        );
    let params = vec![(":q", text(target)), (":file", text(file))];
    s.rows(&sql, params, node_json)
}

/// A synced code title without the ` [<16 hex>]` key hash that code sync appends.
fn without_hash(title: &str) -> &str {
    title
        .strip_suffix(']')
        .and_then(|t| t.rsplit_once(" ["))
        .filter(|(_, hash)| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .map_or(title, |(name, _)| name)
}

fn normalize(path: &str) -> String {
    let p = path.replace('\\', "/");
    p.strip_prefix("./").unwrap_or(&p).to_owned()
}

impl Reader<'_> {
    fn pack_targets(&self, target: &str) -> GResult<Vec<(Value, bool)>> {
        if is_uuid(target) {
            let id = check_id(target)?;
            let found = self.read(false, |s| matching(s, "g.id=:q", &id))?;
            if found.is_empty() {
                return Err(GraphError::api(404, "not_found", "Node not found"));
            }
            return Ok(found);
        }
        let found = self.read(false, |s| {
            let by_path = "g.type IN ('file','module') AND EXISTS (SELECT 1 FROM graph_node_provenance p
                WHERE p.project_id=g.project_id AND p.id=g.id AND p.revision=g.revision
                AND json_extract(p.locator,'$.kind')='repo' AND json_extract(p.locator,'$.path')=:q)";
            let mut found = matching(s, by_path, &normalize(target))?;
            if found.is_empty() && target.contains('#') {
                // The title as given, or followed by the key hash (see `without_hash`).
                let by_title = "g.type='symbol' AND (g.title=:q OR (length(g.title)=length(:q)+19
                    AND substr(g.title,1,length(:q)+2)=:q||' ['))";
                found = matching(s, by_title, &normalize(target))?;
            }
            Ok(found)
        })?;
        if !found.is_empty() {
            return Ok(found);
        }
        let (out, demoted_ids) = self.query_graph_ranked(&GraphQuery {
            text: Some(target.to_owned()),
            limit: Some(1),
            ..GraphQuery::default()
        })?;
        Ok(out["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|n| (n.clone(), demoted_ids.contains(&text_of(n, "id"))))
            .collect())
    }

    /// INV: `target` is a node id, a repo path, `path#symbol`, else search text; the result is
    /// `{target, nodes, edges, truncated}` under `token_budget` (4 bytes per token), <= 2 hops.
    /// Dead ends tagged with the target's path are added, linked or not, as direct neighbours.
    pub fn graph_pack(&self, target: &str, token_budget: usize) -> GResult<Value> {
        let mut targets = self.pack_targets(target)?;
        let mut partial = targets.len() > MAX_TARGETS;
        targets.truncate(MAX_TARGETS);
        let seeds: Vec<String> = targets.iter().map(|(n, _)| text_of(n, "id")).collect();
        let path = (!is_uuid(target)).then(|| normalize(target));
        let (mut found, all) = self.read(false, |s| {
            let (mut found, cut) = neighbourhood(s, &seeds)?;
            partial |= cut;
            let mut traps = path.map_or(Ok(vec![]), |p| dead_ends(s, &p))?;
            partial |= traps.len() > MAX_DEAD_ENDS;
            traps.truncate(MAX_DEAD_ENDS);
            for node in traps {
                match found.iter_mut().find(|(n, ..)| n["id"] == node["id"]) {
                    Some((_, _, distance)) => *distance = (*distance).min(1),
                    None => found.push((node, true, 1)),
                }
            }
            let ids: Vec<String> = found.iter().map(|(n, ..)| text_of(n, "id")).collect();
            let all = s.edges(&ids, None, "both", None, false, false)?;
            Ok((found, all))
        })?;
        partial |= all.len() > 600;
        // A target outside the walk (a document page) is still part of its own pack.
        for (node, is_demoted) in targets {
            if !found.iter().any(|(n, ..)| n["id"] == node["id"]) {
                found.push((node, is_demoted, 0));
            }
        }
        let nodes = found
            .iter()
            .map(|(n, demoted, distance)| pack_node(n, *demoted, *distance))
            .collect();
        let edges = all
            .iter()
            .take(600)
            .map(|e| PackEdge {
                from: text_of(e, "from"),
                to: text_of(e, "to"),
                edge_type: text_of(e, "type"),
            })
            .collect();
        let budget = token_budget.clamp(MIN_TOKEN_BUDGET, MAX_TOKEN_BUDGET);
        let mut out = pack(target.to_owned(), budget, nodes, edges);
        out.truncated |= partial;
        serde_json::to_value(out).map_err(|e| GraphError::api(500, "INVALID_PACK", e.to_string()))
    }

    /// INV: `symbols` are `path#symbol` or bare names; the result is
    /// `{tests: [{path, reason}], unmapped, truncated}`.
    pub fn impacted_tests(&self, paths: &[String], symbols: &[String]) -> GResult<Value> {
        let (files, imports, names) = self.read(false, |s| {
            let sql = graph_visibility(
                false,
                "g.type='imports'",
                "g.type IN ('file','module','symbol')",
                "",
                false,
            );
            let nodes = s.rows(
                &(sql.clone() + "SELECT id, type, title, provenance FROM n"),
                vec![],
                |r| {
                    Ok((
                        r.get::<_, String>("id")?,
                        r.get::<_, String>("type")?,
                        r.get::<_, String>("title")?,
                        r.get::<_, String>("provenance")?,
                    ))
                },
            )?;
            let mut files = HashMap::new();
            let mut names = Vec::new();
            for (id, ty, title, provenance) in nodes {
                if ty == "symbol" {
                    names.push(without_hash(&title).to_owned());
                } else if let Some(path) =
                    repo_path(&serde_json::from_str(&provenance).unwrap_or(Value::Null))
                {
                    files.insert(id, path);
                }
            }
            let imports = s.rows(&(sql + "SELECT from_id, to_id FROM e"), vec![], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            Ok((files, imports, names))
        })?;
        let imports: Vec<(String, String)> = imports
            .iter()
            .filter_map(|(a, b)| Some((files.get(a)?.clone(), files.get(b)?.clone())))
            .collect();
        let files: Vec<String> = files.into_values().collect();

        // Each input with the files it stands for.
        let mut inputs: Vec<(&String, Vec<String>)> =
            paths.iter().map(|p| (p, vec![normalize(p)])).collect();
        for symbol in symbols {
            let of = match symbol.split_once('#') {
                Some((path, _)) => vec![normalize(path)],
                None => {
                    let suffix = format!("#{symbol}");
                    names
                        .iter()
                        .filter_map(|t| t.strip_suffix(&suffix))
                        .map(str::to_owned)
                        .collect()
                }
            };
            inputs.push((symbol, of));
        }
        let changed: Vec<String> = inputs
            .iter()
            .flat_map(|(_, f)| f.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let out = impacted(&changed, &imports, &files);
        let missing: HashSet<&String> = out.unmapped.iter().collect();
        let unmapped: Vec<&String> = inputs
            .iter()
            .filter(|(_, f)| f.iter().all(|f| missing.contains(f)))
            .map(|(input, _)| *input)
            .collect();
        Ok(json!({"tests": out.tests, "unmapped": unmapped, "truncated": out.truncated}))
    }
}
