//! Replays the golden contribution/read scenario captured from the Node server (ticket 1a,
//! fixtures/graph + mcp tools) against the Rust storage and compares semantically: same receipts
//! (conflicts, warnings, revisions), same id sets, same shapes. Placeholders `<uuid#N>` are bound to
//! the ids this run generated, in the order they first appear.

mod common;

use cboard_core::{seams::IdGen, time::Timestamp};
use cboard_storage::graph::{
    contributions::{submit_contribution, Contributor},
    read::{GraphQuery, Reader},
    visibility::set_node_public,
    GraphError,
};
use common::{Fixture, SeqIds};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::atomic::AtomicI64};

type Map = HashMap<String, String>;

fn subst_str(s: &str, map: &mut Map, project: &str, ids: &SeqIds) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(p) = rest.find("<uuid") {
        out.push_str(&rest[..p]);
        let Some(end) = rest[p..].find('>') else {
            break;
        };
        let token = &rest[p..p + end + 1];
        if token == "<uuid:created-project>" {
            out.push_str(project);
        } else if token == "<uuid#4>" {
            // The scenario's "no such node" id: sorts before every real id (keyset cursors).
            out.push_str("00000000-0000-7000-8000-000000000001");
        } else {
            out.push_str(
                map.entry(token.to_owned())
                    .or_insert_with(|| ids.new_id().to_string()),
            );
        }
        rest = &rest[p + end + 1..];
    }
    out.push_str(rest);
    out
}

fn subst(v: &mut Value, map: &mut Map, project: &str, ids: &SeqIds) {
    match v {
        Value::String(s) if s.contains("<uuid") => *s = subst_str(s, map, project, ids),
        Value::Array(a) => a.iter_mut().for_each(|x| subst(x, map, project, ids)),
        Value::Object(o) => o.values_mut().for_each(|x| subst(x, map, project, ids)),
        _ => {}
    }
}

fn is_iso(s: &str) -> bool {
    s.len() == 24 && s.as_bytes()[4] == b'-' && s.ends_with('Z') && s.as_bytes()[10] == b'T'
}

fn is_uuid(s: &str) -> bool {
    cboard_core::graph::documents::is_uuid_shape(s)
}

/// `shape`: arrays compare by length only and ids are not learned (limited, tie-broken listings).
fn check(
    exp: &Value,
    act: &Value,
    path: &str,
    map: &mut Map,
    project: &str,
    shape: bool,
) -> Result<(), String> {
    let fail = |why: String| Err(format!("{path}: {why}\n  expected {exp}\n  actual   {act}"));
    match (exp, act) {
        (Value::String(e), Value::String(a)) => {
            if e == "<uuid:created-project>" {
                return if a == project {
                    Ok(())
                } else {
                    fail("project id".into())
                };
            }
            if e.starts_with("<uuid#") && e.ends_with('>') {
                if shape {
                    return if is_uuid(a) {
                        Ok(())
                    } else {
                        fail("not a uuid".into())
                    };
                }
                return match map.get(e) {
                    Some(m) if m == a => Ok(()),
                    Some(m) => fail(format!("id {e} is {m}")),
                    None if is_uuid(a) => {
                        map.insert(e.clone(), a.clone());
                        Ok(())
                    }
                    None => fail("not a uuid".into()),
                };
            }
            if e == "<ts>" || is_iso(e) {
                return Ok(());
            }
            // Placeholders inside longer text (Markdown anchors, citations): bind through the map.
            let mut bound = String::new();
            let mut rest = e.as_str();
            while let Some(p) = rest.find("<uuid#") {
                let Some(end) = rest[p..].find('>') else {
                    break;
                };
                bound.push_str(&rest[..p]);
                match map.get(&rest[p..p + end + 1]) {
                    Some(m) => bound.push_str(m),
                    None => return fail(format!("unbound {}", &rest[p..p + end + 1])),
                }
                rest = &rest[p + end + 1..];
            }
            bound.push_str(rest);
            if bound == *a {
                Ok(())
            } else {
                fail("text differs".into())
            }
        }
        (Value::Number(e), Value::Number(a)) => {
            if e.as_f64() == a.as_f64() {
                Ok(())
            } else {
                fail("number differs".into())
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                return fail(format!("length {} vs {}", e.len(), a.len()));
            }
            if shape {
                return Ok(());
            }
            let with_id = |v: &[Value]| !v.is_empty() && v.iter().all(|x| x["id"].is_string());
            if with_id(e) && with_id(a) {
                // Sets keyed by id: order of random ids is not comparable.
                let key = |x: &Value, map: &Map| {
                    let id = x["id"].as_str().unwrap_or("");
                    map.get(id).cloned().unwrap_or_else(|| id.to_owned())
                };
                let mut e2: Vec<(String, &Value)> = e.iter().map(|x| (key(x, map), x)).collect();
                let mut a2: Vec<(String, &Value)> = a
                    .iter()
                    .map(|x| (x["id"].as_str().unwrap_or("").to_owned(), x))
                    .collect();
                if e2.iter().any(|(k, _)| k.starts_with("<uuid")) {
                    return fail("unmapped ids in expected set".into());
                }
                e2.sort_by(|x, y| x.0.cmp(&y.0));
                a2.sort_by(|x, y| x.0.cmp(&y.0));
                for ((ek, ev), (ak, av)) in e2.iter().zip(&a2) {
                    if ek != ak {
                        return fail(format!("id set differs: {ek} vs {ak}"));
                    }
                    check(ev, av, &format!("{path}[{ek}]"), map, project, shape)?;
                }
                return Ok(());
            }
            for (i, (x, y)) in e.iter().zip(a).enumerate() {
                check(x, y, &format!("{path}[{i}]"), map, project, shape)?;
            }
            Ok(())
        }
        (Value::Object(e), Value::Object(a)) => {
            let (mut ek, mut ak): (Vec<_>, Vec<_>) = (e.keys().collect(), a.keys().collect());
            ek.sort();
            ak.sort();
            if ek != ak {
                return fail(format!("keys {ek:?} vs {ak:?}"));
            }
            for (k, v) in e {
                check(v, &a[k], &format!("{path}.{k}"), map, project, shape)?;
            }
            Ok(())
        }
        (Value::Null, Value::Null) | (Value::Bool(_), Value::Bool(_)) if exp == act => Ok(()),
        _ => fail("type/value differs".into()),
    }
}

fn csv(p: &Value, k: &str) -> Option<Vec<String>> {
    p[k].as_str()
        .map(|s| s.split(',').map(str::to_owned).collect())
}

fn query_from(p: &Value) -> GraphQuery {
    let int = |k: &str| p[k].as_str().and_then(|s| s.parse::<i64>().ok());
    GraphQuery {
        text: p["text"].as_str().map(str::to_owned),
        types: csv(p, "types"),
        layers: csv(p, "layers"),
        statuses: csv(p, "statuses"),
        node_id: p["node_id"].as_str().map(str::to_owned),
        depth: int("depth"),
        limit: int("limit"),
        cursor: p["cursor"].as_str().map(str::to_owned),
        relations: csv(p, "relations"),
        direction: p["direction"].as_str().map(str::to_owned),
        include_inactive: p["include_inactive"] == "true",
        since: int("since"),
        ..Default::default()
    }
}

fn err_parts(e: &GraphError) -> (u16, String) {
    match e {
        GraphError::Api { status, code, .. } => (*status, (*code).to_owned()),
        other => panic!("unexpected storage error: {other}"),
    }
}

#[test]
fn graph_golden_scenario_replays_with_equal_results() {
    let fx = Fixture::new();
    let ids = SeqIds(AtomicI64::new(1));
    let scopes = vec!["graph:contribute".to_owned(), "graph:context".to_owned()];
    let who = Contributor {
        project_id: &fx.project,
        actor_id: &fx.actor,
        scopes: &scopes,
        can_publish: true,
    };
    let steps: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/graph-scenario.json")).unwrap();
    let mut map: Map = HashMap::new();
    let mut failures: Vec<String> = Vec::new();
    let mut counted = 0;

    for step in &steps {
        let name = step["name"].as_str().unwrap();
        // Request side: bind placeholders (new ones get fresh ids and stay bound). The expected
        // side keeps its placeholders; they are bound when first seen in a result.
        let mut req = step.clone();
        for k in ["body", "params", "args", "node", "page", "slug"] {
            if let Some(v) = req.get_mut(k) {
                subst(v, &mut map, &fx.project, &ids);
            }
        }
        let expect = &step["expect"];
        let status = step["status"].as_u64().unwrap_or(200);
        let op = step["op"].as_str().unwrap();
        let reader_conn = fx.db.writer();
        let reader = Reader::new(&reader_conn, &fx.project, true).unwrap();
        let limited = req["params"]["limit"].is_string() || req["args"]["limit"].is_number();
        let result: Result<Value, GraphError> = match op {
            "contribute" => {
                drop(reader_conn);
                submit_contribution(&fx.db, fx.tick(), &ids, &who, &req["body"])
            }
            "publish" => {
                drop(reader_conn);
                set_node_public(
                    &fx.db,
                    fx.tick(),
                    &fx.project,
                    req["node"].as_str().unwrap(),
                    req["value"].as_bool().unwrap(),
                    &fx.actor,
                )
            }
            "query" => reader.query_graph(&query_from(&req["params"])),
            "node" => reader.get_node(
                req["node"].as_str().unwrap(),
                req["params"]["edge_cursor"].as_str(),
                req["params"]["include_inactive"] == "true",
            ),
            "edges" => {
                let p = &req["params"];
                reader.query_edges(
                    p["namespace"].as_str(),
                    p["cursor"].as_str(),
                    p["limit"].as_str().map_or(200, |s| s.parse().unwrap()),
                    p["include_inactive"] == "true",
                    p["since"].as_str().map(|s| s.parse().unwrap()),
                    csv(p, "layers").as_deref(),
                    false,
                )
            }
            "doc_tree" => reader.document_tree(),
            "doc_page" => {
                reader.document_page(req["slug"].as_str().unwrap(), req["page"].as_str().unwrap())
            }
            "doc_export" => reader
                .render_document(req["slug"].as_str().unwrap(), None)
                .map(|v| v["markdown"].clone()),
            "view" => reader.render_view(req["slug"].as_str().unwrap(), None),
            "mcp" => {
                let a = &req["args"];
                match req["tool"].as_str().unwrap() {
                    "graph_paths" => reader.paths(
                        a["from"].as_str().unwrap(),
                        a["to"].as_str().unwrap(),
                        a["max_depth"].as_i64().unwrap_or(4),
                    ),
                    "graph_changed_since" => reader.changed_since(
                        a["revision"].as_i64().unwrap(),
                        a["limit"].as_i64().unwrap_or(100),
                        a["cursor"].as_str(),
                        None,
                    ),
                    "graph_activity" => {
                        reader.activity(Some(&fx.actor), a["limit"].as_i64().unwrap_or(30), None)
                    }
                    // The recorded answers are older than `totals` (tested in graph_overview.rs)
                    // and the clean-up buckets (tested in graph_clean.rs).
                    "graph_health" => reader.health(fx.last()).map(|mut v| {
                        let answer = v.as_object_mut().unwrap();
                        for key in [
                            "totals",
                            "supersededActive",
                            "closedNotes",
                            "missingFiles",
                            "finished",
                        ] {
                            answer.remove(key);
                        }
                        v
                    }),
                    "render_view" => reader.render_document(a["view"].as_str().unwrap(), None),
                    t => panic!("tool {t}"),
                }
            }
            o => panic!("op {o}"),
        };
        let outcome = match result {
            Ok(actual) if status == 200 => {
                check(expect, &actual, name, &mut map, &fx.project, limited)
            }
            Ok(actual) => Err(format!(
                "{name}: expected status {status}, got success {actual}"
            )),
            Err(e) => {
                let (s, code) = err_parts(&e);
                if u64::from(s) == status && expect["error"]["code"].as_str() == Some(code.as_str())
                {
                    Ok(())
                } else {
                    Err(format!(
                        "{name}: expected {status} {}, got {s} {code}",
                        expect["error"]["code"]
                    ))
                }
            }
        };
        counted += 1;
        if let Err(e) = outcome {
            failures.push(e);
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {counted} steps differ:\n{}",
        failures.len(),
        failures
            .iter()
            .map(|f| f.chars().take(900).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n---\n")
    );
}

#[allow(dead_code)]
fn unused(_: Timestamp) -> Value {
    json!(null)
}
