//! `ServerConfig::start_background = false` builds an `AppState` that only answers in-process calls
//! (`cboard mcp` without a running server): no relay loops and no legacy scene catch-up.

use cboard_core::seams::{Clock, SystemClock, SystemIdGen};
use cboard_server::{build_app_with_state, ensure_local_user, ServerConfig};
use cboard_storage::{projects, Db};
use cboard_sync::scene_store::migrate_all as migrate;
use std::{sync::Arc, time::Duration};

/// A project that still has legacy boards the scene has not imported, and a state built over it.
async fn catch_up_after_build(start_background: bool) -> usize {
    let dir = tempfile::tempdir().unwrap();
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
            Arc::new(Db::open(tempfile::tempdir().unwrap().path().join("d.db")).unwrap()),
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
