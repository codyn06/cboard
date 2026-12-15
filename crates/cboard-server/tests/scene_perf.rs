//! Release-mode timing for #332 (3.1k-row project): `cargo test --release -p cboard-server --test
//! scene_perf -- --ignored --nocapture`. Prints medians and asserts no timing, so it never flakes
//! in CI (the row-level behaviour is tested elsewhere).

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::Instant;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn created(r: &Resp, client: &str) -> String {
    r.json()["created"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["client_id"] == client)
        .unwrap()["node_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing report, run with --release --ignored --nocapture"]
async fn scene_write_and_rooted_read_timings() {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Perf").await;
    let ops_url = format!("/v1/projects/{p}/scene/ops");

    // One design canvas of ~2,490 rows (frames > groups > leaves) ...
    let r = app
        .post(
            &ops_url,
            json!([{"op": "create", "kind": "SpatialCanvas", "client_id": "c",
                    "meta": {"title": "Design", "surface": "design"}}]),
        )
        .await;
    let canvas = created(&r, "c");
    for f in 0..15 {
        let mut ops = vec![
            json!({"op": "create", "kind": "Frame", "client_id": "f", "parent": canvas,
            "meta": {"x": f * 10, "y": 0, "w": 100, "h": 100}}),
        ];
        for g in 0..11 {
            ops.push(json!({"op": "create", "kind": "Group", "client_id": format!("g{g}"), "parent": "$f"}));
            for l in 0..14 {
                ops.push(
                    json!({"op": "create", "kind": "Frame", "parent": format!("$g{g}"),
                    "meta": {"x": l, "y": g, "w": 5, "h": 5}}),
                );
            }
        }
        let r = app.post(&ops_url, Value::Array(ops)).await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    }
    // ... and 15 notebooks of 4 pages with 10 text blocks each (675 rows).
    let mut nb_ids = Vec::new();
    for n in 0..15 {
        let mut ops = vec![
            json!({"op": "create", "kind": "NotebookDoc", "client_id": "nb",
            "meta": {"title": format!("Notebook {n}"), "format": "notebook"}}),
        ];
        for pg in 0..4 {
            ops.push(json!({"op": "create", "kind": "SpatialCanvas", "client_id": format!("p{pg}"), "parent": "$nb"}));
            for b in 0..10 {
                ops.push(json!({"op": "create", "kind": "RichBlock", "parent": format!("$p{pg}"),
                    "text": format!("block {b} of page {pg} in notebook {n}"), "meta": {"block": "paragraph"}}));
            }
        }
        let r = app.post(&ops_url, Value::Array(ops)).await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        nb_ids.push(created(&r, "nb"));
    }
    let total: i64 = app
        .db
        .writer()
        .query_row("SELECT count(*) FROM scene_nodes", [], |r| r.get(0))
        .unwrap();
    println!("rows: {total}");

    let (mut create, mut page, mut rooted, mut unrooted) = (vec![], vec![], vec![], vec![]);
    for i in 0..7 {
        let t = Instant::now();
        let r = app
            .post(
                &ops_url,
                json!([{"op": "create", "kind": "NotebookDoc", "client_id": "nb",
                "meta": {"title": format!("New {i}"), "format": "notebook"}},
                {"op": "create", "kind": "SpatialCanvas", "parent": "$nb"}]),
            )
            .await;
        create.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(r.status, 200);
        let t = Instant::now();
        let r = app
            .post(
                &ops_url,
                json!([{"op": "create", "kind": "SpatialCanvas", "parent": nb_ids[0]}]),
            )
            .await;
        page.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(r.status, 200);
        let t = Instant::now();
        let r = app
            .get(&format!("/v1/projects/{p}/scene?root={canvas}"))
            .await;
        rooted.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(r.json()["nodes"].as_array().unwrap().len(), 15 + 165 + 2310);
        let t = Instant::now();
        let r = app.get(&format!("/v1/projects/{p}/scene")).await;
        unrooted.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(r.status, 200);
    }
    println!("POST create notebook : {:7.1} ms", median(create));
    println!("POST + Page          : {:7.1} ms", median(page));
    println!("GET /scene?root=     : {:7.1} ms", median(rooted));
    println!("GET /scene           : {:7.1} ms", median(unrooted));
}
