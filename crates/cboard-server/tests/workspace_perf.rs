//! Timing of a large Workspace Docs listing (#462), over HTTP. Not run by default:
//! `cargo nextest run --release -p cboard-server --run-ignored only --no-capture -E 'binary(workspace_perf)'`

mod common;

use common::TestApp;
use serde_json::json;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant, SystemTime},
};

const FILES: usize = 3000;
const RUNS: usize = 9;

/// A server with a project bound to `root`, and the path of its listing.
async fn server(root: &Path) -> (TestApp, String) {
    let mut app = TestApp::new();
    app.login().await;
    let project = app.project("Perf").await;
    let path = format!("/v1/projects/{project}/workspace");
    let body = json!({ "root": root.to_str().unwrap() });
    let peer = "127.0.0.1:50000".parse().unwrap();
    let req = app.request_from("PUT", &path, Some(&body), peer);
    assert_eq!(app.send(req).await.status, 200);
    (app, format!("{path}/docs"))
}

async fn listing(app: &mut TestApp, path: &str) -> Duration {
    let start = Instant::now();
    let r = app.get(path).await;
    let took = start.elapsed();
    assert_eq!(r.json()["entries"].as_array().unwrap().len(), FILES);
    took
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

#[tokio::test]
#[ignore = "timing: run by hand in release"]
async fn a_listing_of_3000_files() {
    let repo = cboard_testdir::tempdir().unwrap();
    fs::create_dir_all(repo.path().join(".git")).unwrap();
    fs::create_dir(repo.path().join("docs")).unwrap();
    // Old change times, so that the titles are remembered.
    let old = SystemTime::now() - Duration::from_secs(60);
    for i in 0..FILES {
        let path = repo.path().join(format!("docs/{i:04}.md"));
        fs::write(&path, format!("# Note {i}\n\nSome text.\n")).unwrap();
        let f = fs::File::options().write(true).open(&path).unwrap();
        f.set_modified(old).unwrap();
    }
    // A new server each time has no titles. One more run first warms the file system.
    let mut cold = Vec::new();
    for run in 0..=RUNS {
        let (mut app, path) = server(repo.path()).await;
        let took = listing(&mut app, &path).await;
        if run > 0 {
            cold.push(took);
        }
    }
    let (mut app, path) = server(repo.path()).await;
    listing(&mut app, &path).await;
    let mut unchanged = Vec::new();
    for _ in 0..RUNS {
        unchanged.push(listing(&mut app, &path).await);
    }
    println!(
        "{FILES} files, median of {RUNS}: first listing {:?}, unchanged {:?}",
        median(cold),
        median(unchanged)
    );
}
