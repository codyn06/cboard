//! Suggested relations: `cboard clean --check missingLinks` (#463, part 3).
mod common;

use cboard_storage::graph::read::Reader;
use common::{prov, Fixture};
use serde_json::{json, Value};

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
