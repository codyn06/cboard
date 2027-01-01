//! Migration 0004 (scene rooms): applies on a database that already holds projects and legacy
//! relay rooms, leaves those rows as they were, and adds `project_scene_rooms`.

use cboard_storage::{
    migrate::{migrate, migrate_with_hook},
    Db, DbError,
};

const PROJECT: &str = "019a4000-0000-7000-8000-0000000000aa";

/// Runs migrations 1 to 3 only, by failing the hook for version 4.
fn db_at_v3(path: &std::path::Path) -> Db {
    let db = Db::open(path).unwrap();
    let err = migrate_with_hook(&db, &|_, v| {
        if v == 4 {
            Err(DbError::coded(
                cboard_core::error::DbCode::Internal,
                "stop at v3",
            ))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert!(err.to_string().contains("stop at v3"), "{err}");
    db
}

#[test]
fn scene_rooms_table_is_added_next_to_existing_legacy_rooms() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db = db_at_v3(&tmp.path().join("cboard.db"));
    db.writer()
        .execute_batch(&format!(
            "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{PROJECT}', 'P', 'private', 'u1');
             INSERT INTO project_sync_rooms(project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv)
               VALUES ('{PROJECT}', 'room-legacy', 'http://relay', 'tok', 1, X'0102', X'03');"
        ))
        .unwrap();
    assert_eq!(migrate(&db).unwrap(), vec![4, 5, 6]);

    let conn = db.writer();
    let legacy: (String, Vec<u8>, Vec<u8>) = conn
        .query_row(
            "SELECT room_id, loro_snapshot, last_synced_vv FROM project_sync_rooms WHERE project_id = ?1",
            [PROJECT],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(legacy, ("room-legacy".into(), vec![1, 2], vec![3]));

    conn.execute(
        "INSERT INTO project_scene_rooms(project_id, room_id, share_token) VALUES (?1, 'room-scene', 'tok2')",
        [PROJECT],
    )
    .unwrap();
    let updated: String = conn
        .query_row(
            "SELECT updated_at FROM project_scene_rooms WHERE project_id = ?1",
            [PROJECT],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!updated.is_empty());
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('project_scene_rooms') ORDER BY cid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        columns,
        ["project_id", "room_id", "share_token", "updated_at"]
    );
    // One scene room per project, and room ids are unique.
    assert!(conn
        .execute(
            "INSERT INTO project_scene_rooms(project_id, room_id, share_token) VALUES (?1, 'other', 't')",
            [PROJECT],
        )
        .is_err());
    assert!(conn
        .execute(
            "INSERT INTO project_scene_rooms(project_id, room_id, share_token) VALUES ('missing', 'x', 't')",
            [],
        )
        .is_err(), "the project must exist");
}
