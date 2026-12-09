//! Migration 0004 (sync doc kind): existing relay rooms become 'legacy'; the column defaults to
//! 'legacy' and accepts only the two known kinds.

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

fn insert_room(db: &Db, project: &str, room: &str) {
    db.writer()
        .execute(
            "INSERT INTO project_sync_rooms(project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv)
             VALUES (?1, ?2, 'http://relay', 'tok', 1, X'00', X'')",
            [project, room],
        )
        .unwrap();
}

#[test]
fn existing_rooms_become_legacy_and_new_rows_default_to_legacy() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db = db_at_v3(&tmp.path().join("cboard.db"));
    db.writer()
        .execute_batch(&format!(
            "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{PROJECT}', 'P', 'private', 'u1');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('p2', 'P2', 'private', 'u1');"
        ))
        .unwrap();
    insert_room(&db, PROJECT, "room-old");
    assert_eq!(migrate(&db).unwrap(), vec![4]);

    let conn = db.writer();
    let (kind, snapshot): (String, Vec<u8>) = conn
        .query_row(
            "SELECT doc_kind, loro_snapshot FROM project_sync_rooms WHERE project_id = ?1",
            [PROJECT],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(kind, "legacy");
    assert_eq!(snapshot, vec![0], "existing room data is kept");
    let (notnull, default): (i64, String) = conn
        .query_row(
            "SELECT \"notnull\", dflt_value FROM pragma_table_info('project_sync_rooms') WHERE name = 'doc_kind'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((notnull, default.as_str()), (1, "'legacy'"));
    drop(conn);

    insert_room(&db, "p2", "room-new");
    let conn = db.writer();
    let kind: String = conn
        .query_row(
            "SELECT doc_kind FROM project_sync_rooms WHERE project_id = 'p2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kind, "legacy");
    conn.execute(
        "UPDATE project_sync_rooms SET doc_kind = 'scene' WHERE project_id = 'p2'",
        [],
    )
    .unwrap();
    assert!(conn
        .execute(
            "UPDATE project_sync_rooms SET doc_kind = 'other' WHERE project_id = 'p2'",
            [],
        )
        .is_err());
}
