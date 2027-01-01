//! `ServerConfig::start_background = false` builds an `AppState` that only answers in-process calls
//! (`cboard mcp` without a running server): no relay loops and no legacy scene catch-up.

#[cfg(feature = "pdf")]
#[allow(dead_code)]
#[path = "common/pdf.rs"]
mod pdf_fixture;

use cboard_core::seams::{Clock, SystemClock, SystemIdGen};
use cboard_server::{app::AppState, build_app_with_state, ensure_local_user, ServerConfig};
use cboard_storage::{projects, Db};
use cboard_sync::scene_store::migrate_all as migrate;
use std::{sync::Arc, time::Duration};

/// A project that still has legacy boards the scene has not imported, and a state built over it.
async fn catch_up_after_build(start_background: bool) -> usize {
    let dir = cboard_testdir::tempdir().unwrap();
    let db = Db::open(dir.path().join("t.db")).unwrap();
    migrate(&db).unwrap();
    let now = SystemClock.now();
    let user = ensure_local_user(&db, &SystemIdGen, now).unwrap();
    let project = projects::create(&db, &SystemIdGen, now, &user, "Offline", "private").unwrap()
        ["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut cfg = ServerConfig::new(Arc::new(db), vec![9u8; 32], user);
    cfg.start_background = start_background;
    let (_router, state) = build_app_with_state(cfg).unwrap();
    if start_background {
        // Read-only: `catch_up_legacy` imports by itself, so it cannot be the poll.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while state
            .db
            .writer()
            .query_row(
                "SELECT count(*) FROM scene_nodes WHERE project_id = ?1",
                [&project],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            == 0
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the startup catch-up never imported the legacy boards"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    } else {
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    state.scene.catch_up_legacy(&project).await.unwrap()
}

#[tokio::test]
async fn start_background_false_skips_the_legacy_scene_catch_up() {
    assert!(
        catch_up_after_build(false).await > 0,
        "nothing imported the project's legacy boards yet"
    );
}

#[tokio::test]
async fn start_background_defaults_to_the_catch_up_at_startup() {
    assert!(
        ServerConfig::new(
            Arc::new(Db::open(cboard_testdir::tempdir().unwrap().path().join("d.db")).unwrap()),
            vec![9u8; 32],
            String::new()
        )
        .start_background
    );
    assert_eq!(
        catch_up_after_build(true).await,
        0,
        "the startup catch-up already imported them"
    );
}

/// A server over the database in `dir`, and the projects `titles` made in it.
fn server(dir: &std::path::Path, titles: &[&str], idle: Duration) -> (Arc<AppState>, Vec<String>) {
    let db = Db::open(dir.join("t.db")).unwrap();
    migrate(&db).unwrap();
    let now = SystemClock.now();
    let user = ensure_local_user(&db, &SystemIdGen, now).unwrap();
    let make = |t: &&str| {
        let p = projects::create(&db, &SystemIdGen, now, &user, t, "private").unwrap();
        p["id"].as_str().unwrap().to_owned()
    };
    let projects = titles.iter().map(make).collect();
    let mut cfg = ServerConfig::new(Arc::new(db), vec![9u8; 32], user);
    cfg.scene_idle_time = idle;
    (build_app_with_state(cfg).unwrap().1, projects)
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("not in time: {what}");
}

const LONG: Duration = Duration::from_secs(3600);

#[tokio::test]
async fn a_start_loads_only_projects_with_new_older_rows() {
    let dir = cboard_testdir::tempdir().unwrap();
    let (st, _) = server(dir.path(), &["One", "Two"], LONG);
    until("the import of both", || {
        st.scene.projects_to_catch_up().unwrap().is_empty()
    })
    .await;
    drop(st);

    let (st, new) = server(dir.path(), &["Three"], LONG);
    until("the import of the new one", || {
        st.scene.projects_to_catch_up().unwrap().is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(st.scene.loaded_projects(), 1, "only {new:?}");
}

#[tokio::test]
async fn a_project_that_is_not_open_leaves_memory() {
    let dir = cboard_testdir::tempdir().unwrap();
    let (st, projects) = server(dir.path(), &["One", "Two"], Duration::from_millis(100));
    *st.active_project_id.write().unwrap() = Some(projects[0].clone());
    until("the import of both", || {
        st.scene.projects_to_catch_up().unwrap().is_empty()
    })
    .await;
    for p in &projects {
        st.scene.read(p, |_| ()).await.unwrap();
    }
    until("one of them left", || st.scene.loaded_projects() == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(st.scene.loaded_projects(), 1, "the open project stays");

    let weak = Arc::downgrade(&st);
    drop(st);
    until("the server's end", || weak.strong_count() == 0).await;
}

/// The older whiteboard of an unfinished import must not be carried into its scene, and the next
/// start deletes what an import left when it was cut off.
#[tokio::test]
async fn a_start_clears_up_an_unfinished_import() {
    let dir = cboard_testdir::tempdir().unwrap();
    let db = Arc::new(Db::open(dir.path().join("t.db")).unwrap());
    migrate(&db).unwrap();
    let user = ensure_local_user(&db, &SystemIdGen, SystemClock.now()).unwrap();
    let hidden = "01900000-0000-7000-8000-00000000000a";
    db.write(|c| {
        c.execute(
            "INSERT INTO projects(id, title, visibility, owner_id) VALUES (?1, 'Hidden', 'private', ?2)",
            [hidden, &user],
        )?;
        c.execute("INSERT INTO project_delete_guard(project_id) VALUES (?1)", [hidden])?;
        c.execute(
            "INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind)
             VALUES ('01900000-0000-7000-8000-00000000000b', ?1, 'human', 'B', ?2, 'system')",
            [hidden, &user],
        )
    })
    .unwrap();
    let build = |start_background| {
        let mut cfg = ServerConfig::new(Arc::clone(&db), vec![9u8; 32], user.clone());
        cfg.start_background = start_background;
        build_app_with_state(cfg).unwrap()
    };
    let (_router, state) = build(false);
    assert_eq!(
        state.scene.projects_to_catch_up().unwrap(),
        Vec::<String>::new()
    );

    let (_router, _state) = build(true);
    let left = || {
        db.reader()
            .unwrap()
            .query_row(
                "SELECT (SELECT count(*) FROM projects) + (SELECT count(*) FROM whiteboards)
                      + (SELECT count(*) FROM project_delete_guard)",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while left() > 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the unfinished import is still stored"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(feature = "pdf")]
#[tokio::test]
async fn idle_pdf_caches_are_emptied() {
    let dir = cboard_testdir::tempdir().unwrap();
    let (st, _) = server(dir.path(), &[], Duration::from_millis(100));
    let bytes = Arc::new(pdf_fixture::tiny_pdf(&[(100.0, 100.0)]));
    let doc = cboard_server::pdf::parse(bytes).unwrap();
    st.pdf.keep_doc("a", Arc::new(doc));
    assert!(st.pdf.cached_bytes() > 0);
    until("the PDF caches emptied", || st.pdf.cached_bytes() == 0).await;

    let weak = Arc::downgrade(&st);
    drop(st);
    until("the server's end", || weak.strong_count() == 0).await;
}
