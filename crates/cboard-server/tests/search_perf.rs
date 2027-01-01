//! Release-mode timing for #431 (20k scene nodes, 20k graph nodes): `cargo test --release -p
//! cboard-server --test search_perf -- --ignored --nocapture`. Prints medians, asserts no timing.

mod common;
#[path = "../../cboard-storage/src/graph/test_seed.rs"]
mod test_seed;

use common::*;
use serde_json::json;
use std::time::Instant;
use test_seed::{Rng, SeedRow};

const WORDS: &[&str] = &[
    "load", "heads", "edge", "node", "probe", "apply", "submit", "query", "project", "revision",
    "token", "cursor", "batch", "receipt", "status", "title", "alias", "merge", "stamp", "write",
];

fn sentence(rng: &mut Rng, n: usize) -> String {
    (0..n)
        .map(|_| rng.pick(WORDS))
        .collect::<Vec<_>>()
        .join(" ")
}

/// id, parent, kind, depth, title, text, meta.
type Row = (
    String,
    Option<String>,
    &'static str,
    usize,
    String,
    String,
    String,
);

#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing report, run with --release --ignored --nocapture"]
async fn search_timings() {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Perf").await;
    let user = app.user.clone();
    let mut rng = Rng::new(431);

    // 100 notebooks of 10 pages with 18 blocks, and one design canvas of 1000 layers.
    let mut scene: Vec<Row> = Vec::new();
    for n in 0..100 {
        let nb = format!("n{n}");
        let meta = json!({"format": if n % 2 == 0 { "notebook" } else { "document" }});
        scene.push((
            nb.clone(),
            None,
            "NotebookDoc",
            0,
            sentence(&mut rng, 2),
            String::new(),
            meta.to_string(),
        ));
        for pg in 0..10 {
            let page = format!("n{n}p{pg}");
            scene.push((
                page.clone(),
                Some(nb.clone()),
                "SpatialCanvas",
                1,
                String::new(),
                String::new(),
                "{}".into(),
            ));
            for b in 0..18 {
                let text = sentence(&mut rng, 20);
                scene.push((
                    format!("{page}b{b}"),
                    Some(page.clone()),
                    "RichBlock",
                    2,
                    text.clone(),
                    text,
                    "{}".into(),
                ));
            }
        }
    }
    scene.push((
        "c".into(),
        None,
        "SpatialCanvas",
        0,
        "Design".into(),
        String::new(),
        json!({"surface": "design"}).to_string(),
    ));
    for i in 0..1000 {
        let text = sentence(&mut rng, 4);
        scene.push((
            format!("t{i}"),
            Some("c".into()),
            "TextNode",
            1,
            text.clone(),
            text,
            "{}".into(),
        ));
    }
    let nodes: Vec<SeedRow> = (0..20_000)
        .map(|i| SeedRow {
            id: test_seed::seed_id(431, i),
            ty: ["decision", "task", "claim", "question"][i % 4].into(),
            title: sentence(&mut rng, 5),
            aliases: vec![],
            lifecycle: "active".into(),
            body: sentence(&mut rng, 40),
            properties: None,
            namespace: None,
        })
        .collect();
    app.db
        .write(|c| {
            let mut insert = c.prepare(
                "INSERT INTO scene_nodes(project_id, node_id, parent_id, kind, position, depth, title, text, meta, valid)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1)",
            )?;
            for (i, (id, parent, kind, depth, title, text, meta)) in scene.iter().enumerate() {
                insert.execute((&p, id, parent, kind, i as i64, *depth as i64, title, text, meta))?;
            }
            test_seed::seed_rows(c, &p, &user, &nodes)?;
            Ok::<_, cboard_storage::DbError>(())
        })
        .unwrap();
    println!("scene nodes: {}, graph nodes: {}", scene.len(), nodes.len());

    for q in [
        "e",
        "lo",
        "project",
        "proje",
        "cursor merge",
        "zzzqqq",
        "qz",
    ] {
        let url = format!("/v1/projects/{p}/search?q={}", q.replace(' ', "+"));
        let mut ms = Vec::new();
        let mut hits = 0;
        for _ in 0..7 {
            let t = Instant::now();
            let r = app.get(&url).await;
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(r.status, 200);
            hits = r.json()["hits"].as_array().unwrap().len();
        }
        ms.sort_by(f64::total_cmp);
        println!(
            "{q:>14}: median {:6.1} ms, max {:6.1} ms, {hits} hits",
            ms[3], ms[6]
        );
    }
}
