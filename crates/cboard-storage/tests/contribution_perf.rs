//! Timing of `submit_contribution` against a seeded TempDir database (never a user's database).
//! Run: `cargo test -p cboard-storage --release --test contribution_perf -- --ignored --nocapture`.
#[path = "../src/graph/test_seed.rs"]
mod test_seed;

use std::path::Path;
use std::time::Instant;

use cboard_core::{seams::SystemIdGen, time::Timestamp};
use cboard_storage::{
    graph::contributions::{submit_contribution, Contributor},
    migrate::migrate,
    Db,
};
use serde_json::{json, Value};
use test_seed::{code_title, seed, Rng};

const PROJECT: &str = "019a4000-0000-7000-8000-0000000000aa";
const ACTOR: &str = "019a4000-0000-7000-8000-0000000000bb";

/// A migrated database file at `path` with one project and `n` seeded symbol heads.
fn seeded(path: &Path, n: usize) -> (Db, Vec<String>) {
    let db = Db::open(path).unwrap();
    migrate(&db).unwrap();
    db.writer()
        .execute(
            "INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private',?2)",
            (PROJECT, ACTOR),
        )
        .unwrap();
    // Each new head makes SQLite look for nodes merged into it, and no index covers that foreign key:
    // without this one, seeding is quadratic. Dropped again, so the timed calls see the real schema.
    db.writer()
        .execute_batch("CREATE INDEX seed_merged ON graph_nodes(project_id, merged_into)")
        .unwrap();
    let info = db
        .write(|conn| seed(conn, PROJECT, ACTOR, n, 0x5eed))
        .unwrap();
    db.writer().execute_batch("DROP INDEX seed_merged").unwrap();
    (db, info.ids)
}

/// A WAL-safe copy (VACUUM INTO, outside any transaction), reopened and checked.
fn copy(db: &Db, to: &Path, heads: i64) -> Db {
    db.writer()
        .execute_batch(&format!(
            "VACUUM INTO '{}'",
            to.display().to_string().replace('\'', "''")
        ))
        .unwrap();
    let copy = Db::open(to).unwrap();
    let got: i64 = copy
        .writer()
        .query_row("SELECT count(*) FROM graph_node_heads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(got, heads, "copy lost rows");
    copy
}

fn prov() -> Value {
    json!([{"kind": "url", "ref": "https://example.org/x"}])
}

fn new_nodes(k: usize, salt: u64) -> Value {
    let mut rng = Rng::new(salt);
    let nodes: Vec<Value> = (0..k)
        .map(|_| json!({"type": "symbol", "title": code_title(&mut rng), "body": "", "provenance": prov()}))
        .collect();
    json!({"contributionId": format!("nodes-{salt}"), "nodes": nodes})
}

fn supersedes(ids: &[String]) -> Value {
    let revisions: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({"nodeId": id, "expectedRevision": 1, "lifecycle": "superseded",
                         "reason": "Absent from repository snapshot", "provenance": prov()})
        })
        .collect();
    json!({"contributionId": "supersede", "revisions": revisions})
}

fn edges(ids: &[String], k: usize) -> Value {
    let edges: Vec<Value> = (0..k)
        .map(|i| json!({"type": "references", "from": ids[2 * i], "to": ids[2 * i + 1], "provenance": prov()}))
        .collect();
    json!({"contributionId": "edges", "edges": edges})
}

fn time(db: &Db, body: &Value) -> f64 {
    let scopes = vec!["graph:contribute".to_owned(), "graph:context".to_owned()];
    let who = Contributor {
        project_id: PROJECT,
        actor_id: ACTOR,
        scopes: &scopes,
        can_publish: true,
    };
    let start = Instant::now();
    let r = submit_contribution(
        db,
        Timestamp::from_unix_ms(1_800_000_000_000),
        &SystemIdGen,
        &who,
        body,
    )
    .unwrap();
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(r["status"], "applied", "{r}");
    ms
}

#[test]
#[ignore = "timing benchmark; run with --release -- --ignored --nocapture"]
fn contribution_timing() {
    let dir = tempfile::tempdir().unwrap();
    println!("| case | N | items | total ms | ms/item |");
    println!("|---|---|---|---|---|");
    for n in [400usize, 10_000, 50_000] {
        let start = Instant::now();
        let (db, ids) = seeded(&dir.path().join(format!("seed-{n}.db")), n);
        eprintln!("seeded N={n} in {:.1}s", start.elapsed().as_secs_f64());
        let mut case = 0;
        for k in [1usize, 50, 200] {
            for (name, body) in [
                ("new nodes", new_nodes(k, 0xabc + k as u64)),
                ("supersedes", supersedes(&ids[..k])),
                ("edges", edges(&ids, k)),
            ] {
                case += 1;
                let db = copy(
                    &db,
                    &dir.path().join(format!("case-{n}-{case}.db")),
                    n as i64,
                );
                let ms = time(&db, &body);
                println!("| {name} | {n} | {k} | {ms:.0} | {:.2} |", ms / k as f64);
            }
        }
    }
}
