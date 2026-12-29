//! How long an import keeps other writes waiting (#422): 20k scene nodes, 20k graph nodes and edges,
//! 500 MB of files. `cargo test --release -p cboard-server --test import_perf -- --ignored
//! --nocapture`. Prints, asserts no timing.

mod common;
#[path = "../../cboard-storage/src/graph/test_seed.rs"]
mod test_seed;

use cboard_core::seams::{Clock, SystemClock, SystemIdGen};
use cboard_server::archive::{export_project, import_project};
use cboard_storage::Db;
use common::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use test_seed::{Rng, SeedRow};

const WORDS: &[&str] = &["load", "heads", "edge", "node", "probe", "apply", "merge"];
const FILES: usize = 10;

fn sentence(rng: &mut Rng, n: usize) -> String {
    let words: Vec<_> = (0..n).map(|_| rng.pick(WORDS)).collect();
    words.join(" ")
}

async fn seed(app: &mut TestApp) -> String {
    app.login().await;
    let p = app.project("Big").await;
    let mut rng = Rng::new(422);
    for _ in 0..40 {
        let mut ops = vec![
            json!({"op": "create", "kind": "NotebookDoc", "client_id": "n", "meta": {"title": "Notes"}}),
        ];
        for _ in 0..499 {
            ops.push(json!({"op": "create", "kind": "RichBlock", "parent": "$n",
                "meta": {"block": "paragraph"}, "text": sentence(&mut rng, 20)}));
        }
        for part in ops.chunks(500) {
            let r = app
                .post(&format!("/v1/projects/{p}/scene/ops"), Value::from(part))
                .await;
            assert!(r.status < 300, "{}", String::from_utf8_lossy(&r.body));
        }
    }
    let nodes: Vec<SeedRow> = (0..20_000)
        .map(|i| SeedRow {
            id: test_seed::seed_id(422, i),
            ty: ["decision", "task", "claim", "question"][i % 4].into(),
            title: sentence(&mut rng, 5),
            aliases: vec![],
            lifecycle: "active".into(),
            body: sentence(&mut rng, 40),
            properties: None,
            namespace: None,
        })
        .collect();
    let user = app.user.clone();
    app.db
        .write(|c| {
            test_seed::seed_rows(c, &p, &user, &nodes)?;
            for i in 0..19_800 {
                let id = test_seed::seed_id(423, i);
                c.prepare_cached(
                    "INSERT INTO graph_edge_heads(project_id, id, revision) VALUES (?1, ?2, 1)",
                )?
                .execute([&p, &id])?;
                c.prepare_cached(
                    "INSERT INTO graph_edges(project_id, id, revision, type, from_id, to_id, properties,
                       derivation, lifecycle, created_by, contribution_id, graph_revision)
                     VALUES (?1, ?2, 1, 'mentions', ?3, ?4, '{}', 'extracted', 'active', ?5, 'seed', 1)",
                )?
                .execute([&p, &id, &nodes[i].id, &nodes[i + 200].id, &user])?;
            }
            Ok::<_, cboard_storage::DbError>(())
        })
        .unwrap();
    for _ in 0..FILES {
        let mut data = b"%PDF-1.7 ".to_vec();
        while data.len() < 50 << 20 {
            data.extend(rng.next().to_le_bytes());
        }
        data.truncate(50 << 20);
        app.db
            .write(|c| {
                c.execute(
                    "INSERT INTO project_assets(project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind)
                     VALUES (?1, ?2, 'application/pdf', 'pdf', ?3, ?4, ?5, 'human')",
                    rusqlite::params![p, format!("{:x}", Sha256::digest(&data)), data.len() as i64, data, user],
                )
            })
            .unwrap();
    }
    p
}

/// Writes over and over on `db` until `stop`, and returns the waits, shortest first.
fn waits(db: &Db, stop: &AtomicBool) -> Vec<Duration> {
    let mut waits = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let t = Instant::now();
        let done = db.write(|c| c.execute("UPDATE users SET display_name = display_name", []));
        waits.push(t.elapsed());
        if let Err(e) = done {
            println!("  a write failed after {:?}: {e}", t.elapsed());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    waits.sort();
    waits
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing report, run with --release --ignored --nocapture"]
async fn import_timings() {
    let mut app = TestApp::new();
    let t = Instant::now();
    let p = seed(&mut app).await;
    println!("seeded in {:?}", t.elapsed());
    let mut file = tempfile::tempfile().unwrap();
    let t = Instant::now();
    export_project(&app.db, &p, SystemClock.now(), &mut file).unwrap();
    println!("export: {:?}", t.elapsed());

    for database in ["same", "empty"] {
        let empty = TestApp::new();
        let app = if database == "same" { &app } else { &empty };
        // The app's own writes, and those of another process.
        let other = Db::open(app.dir.path().join("t.db")).unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            let here = s.spawn(|| waits(&app.db, &stop));
            let there = s.spawn(|| waits(&other, &stop));
            let t = Instant::now();
            let done = import_project(&app.db, &SystemIdGen, &app.user, file.try_clone().unwrap());
            println!("import, {database} database: {:?}", t.elapsed());
            stop.store(true, Ordering::Relaxed);
            for (who, waits) in [("app", here), ("other process", there)] {
                let waits = waits.join().unwrap();
                println!(
                    "  {who}: {} writes, median wait {:?}, 95% {:?}, longest {:?}",
                    waits.len(),
                    waits[waits.len() / 2],
                    waits[waits.len() * 95 / 100],
                    waits[waits.len() - 1]
                );
            }
            done.unwrap();
        });
    }
}
