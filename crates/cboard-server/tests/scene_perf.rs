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

/// Peak memory of this process so far, in MB. 0 where it is not known.
fn peak_mb() -> f64 {
    #[cfg(target_os = "linux")]
    if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
        let kb = s
            .lines()
            .find_map(|l| l.strip_prefix("VmHWM:"))
            .and_then(|v| v.trim().trim_end_matches(" kB").parse::<f64>().ok());
        return kb.unwrap_or(0.0) / 1024.0;
    }
    0.0
}

/// #424: the time of one small edit must not follow the size of the project.
/// #423: nor must the time and size of the notebook list read, beside the whole read it replaced.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing report, run with --release --ignored --nocapture"]
async fn one_small_edit_timings() {
    for (notebooks, strokes) in [(60, 0), (240, 0), (1, 5_000)] {
        let mut app = TestApp::new();
        app.login().await;
        let p = app.project("Perf").await;
        let ops_url = format!("/v1/projects/{p}/scene/ops");
        let (mut block, mut page, mut layer) = Default::default();
        for n in 0..notebooks {
            let mut ops = vec![
                json!({"op": "create", "kind": "NotebookDoc", "client_id": "nb",
                "meta": {"title": format!("Notebook {n}"), "format": "notebook"}}),
            ];
            for pg in 0..4 {
                ops.push(json!({"op": "create", "kind": "SpatialCanvas", "client_id": format!("p{pg}"), "parent": "$nb"}));
                for b in 0..10 {
                    ops.push(
                        json!({"op": "create", "kind": "RichBlock", "parent": format!("$p{pg}"),
                        "client_id": format!("b{pg}-{b}"), "meta": {"block": "paragraph"},
                        "text": format!("block {b} of page {pg} in notebook {n}")}),
                    );
                }
            }
            ops.push(
                json!({"op": "create", "kind": "InkLayer", "client_id": "ink", "parent": "$p0"}),
            );
            let r = app.post(&ops_url, Value::Array(ops)).await;
            assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
            (block, page, layer) = (created(&r, "b0-0"), created(&r, "p0"), created(&r, "ink"));
        }
        let points: Vec<Value> = (0..80)
            .map(|i| json!([f64::from(i) * 1.37, f64::from(i) * 0.71, 0.5]))
            .collect();
        let stroke = json!({"op": "create", "kind": "InkStroke", "parent": layer,
            "meta": {"points": points, "color": "#111111", "width": 2}});
        for _ in 0..strokes / 100 {
            let r = app
                .post(&ops_url, Value::Array(vec![stroke.clone(); 100]))
                .await;
            assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        }
        let rows: i64 = app
            .db
            .writer()
            .query_row("SELECT count(*) FROM scene_nodes", [], |r| r.get(0))
            .unwrap();
        println!("rows: {rows}, strokes: {strokes}");
        for path in ["scene", "scene/notebooks"] {
            let (mut times, mut bytes) = (Vec::new(), 0);
            for _ in 0..7 {
                let t = Instant::now();
                let r = app.get(&format!("/v1/projects/{p}/{path}")).await;
                times.push(t.elapsed().as_secs_f64() * 1e3);
                assert_eq!(r.status, 200);
                bytes = r.body.len();
            }
            println!(
                "GET /{path:15} median {:7.2} ms, {bytes} bytes",
                median(times)
            );
        }
        for (name, op) in [
            (
                "edit text",
                json!({"op": "edit_text", "node": block, "pos": 0, "delete": 0, "insert": "x"}),
            ),
            (
                "add a block",
                json!({"op": "create", "kind": "RichBlock", "parent": page, "text": "new"}),
            ),
            (
                "add a block first",
                json!({"op": "create", "kind": "RichBlock", "parent": page, "index": 0, "text": "new"}),
            ),
            ("add a stroke", stroke.clone()),
            (
                "refused edit",
                json!({"op": "edit_text", "node": block, "pos": 90_000, "delete": 0, "insert": "x"}),
            ),
        ] {
            let mut times = Vec::new();
            for _ in 0..21 {
                let t = Instant::now();
                app.post(&ops_url, json!([op])).await;
                times.push(t.elapsed().as_secs_f64() * 1e3);
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!(
                "{name:20} median {:7.2} ms, quartiles {:7.2} to {:7.2}",
                times[10], times[5], times[15]
            );
        }
        println!("peak memory: {:.0} MB", peak_mb());
    }
}
