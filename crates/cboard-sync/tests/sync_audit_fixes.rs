//! Regression tests for audit findings P1-4, P1-5, P1-6, P2-1, and P2-2.

mod common;

use cboard_core::{
    board::wire_element,
    seams::{Clock, IdGen, SystemClock, SystemIdGen},
};
use cboard_storage::{access::Principal, boards, journal, projects};
use cboard_sync::{
    chunk::{export_chunked_updates, MAX_WS_FRAME_BYTES},
    client::{run_room_loop, TAG_UPDATE},
    doc::{capture_project_into_doc, load_doc, project_doc_to_sqlite_for_project},
    get_project_sync,
    scene_store::Origin,
    RoomRecord, SyncError,
};
use common::{connect_room, ops, peer, start_relay, wait_until};
use futures_util::SinkExt;
use loro::{ExportMode, LoroDoc, VersionVector};
use serde_json::json;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

fn pseudo_random_ascii(seed: u64, len: usize) -> String {
    let mut state = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let b = b'a' + (state % 26) as u8;
        out.push(b as char);
    }
    out
}

/// A receives an entry B wrote, so A's room loop is past its connect-time capture.
async fn wait_for_room_loops(a: &common::Peer, b: &common::Peer, pid: &str) {
    let created = journal::create(
        &b.db,
        &SystemIdGen,
        SystemClock.now(),
        &Principal::Human { id: b.user.clone() },
        pid,
        &json!({ "kind": "note", "title": "Ready", "body_md": "" }),
    )
    .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    b.mgr.notify_local_change(pid);
    wait_until("A receives B's entry", || async {
        a.db.writer()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM journal_entries WHERE id = ?1)",
                [&id],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
    })
    .await;
}

#[tokio::test]
async fn p1_4_remote_update_preserves_uncaptured_local_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));

    let pid = a.new_project("Race Safety");
    let human_board_id = {
        let conn = a.db.writer();
        boards::list_boards(&conn, &pid)
            .unwrap()
            .into_iter()
            .find(|b| b.surface == cboard_core::policy::Surface::Human)
            .unwrap()
            .id
    };

    let init_el = wire_element(&json!({
        "id": "el-local",
        "type": "rectangle",
        "version": 1,
        "versionNonce": 10,
        "index": "a0",
        "isDeleted": false
    }))
    .unwrap();
    a.db.write(|conn| {
        boards::apply_ops(
            conn,
            SystemClock.now(),
            &human_board_id,
            &a.user,
            "op-init",
            &[init_el],
        )
    })
    .unwrap();

    let principal_a = Principal::Human { id: a.user.clone() };
    let created_j = journal::create(
        &a.db,
        &SystemIdGen,
        SystemClock.now(),
        &principal_a,
        &pid,
        &json!({ "kind": "note", "title": "Original journal", "body_md": "v1" }),
    )
    .unwrap();
    let journal_id = created_j["id"].as_str().unwrap().to_owned();

    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();
    wait_for_room_loops(&a, &b, &pid).await;

    // Make local edits on A directly in SQLite WITHOUT calling `notify_local_change`,
    // simulating a local write whose notification is still queued when TAG_UPDATE arrives.
    a.db.write(|conn| {
        conn.execute(
            "UPDATE whiteboards SET name = 'Local Uncaptured Name' WHERE id = ?1",
            [&human_board_id],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();
    let updated_el = wire_element(&json!({
        "id": "el-local",
        "type": "rectangle",
        "version": 2,
        "versionNonce": 777,
        "index": "a0",
        "isDeleted": false
    }))
    .unwrap();
    a.db.write(|conn| {
        boards::apply_ops(
            conn,
            SystemClock.now(),
            &human_board_id,
            &a.user,
            "op-local-uncaptured",
            &[updated_el],
        )
    })
    .unwrap();
    journal::update(
        &a.db,
        SystemClock.now(),
        &principal_a,
        &pid,
        &journal_id,
        &json!({ "title": "Local Uncaptured Journal" }),
    )
    .unwrap();

    // Concurrently B makes an unrelated edit and pushes it over the relay.
    let remote_el = wire_element(&json!({
        "id": "el-remote",
        "type": "ellipse",
        "version": 1,
        "versionNonce": 20,
        "index": "a1",
        "isDeleted": false
    }))
    .unwrap();
    b.db.write(|conn| {
        boards::apply_ops(
            conn,
            SystemClock.now(),
            &human_board_id,
            &b.user,
            "op-remote",
            &[remote_el],
        )
    })
    .unwrap();
    b.mgr.notify_local_change(&pid);

    // Wait until A has projected B's remote element.
    wait_until("A receives B's remote element", || async {
        let conn = a.db.writer();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM whiteboard_elements WHERE board_id = ?1 AND element_id = 'el-remote')",
            [&human_board_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
    })
    .await;

    // A's uncaptured local edits MUST survive projection of B's update!
    {
        let conn = a.db.writer();
        let board_name: String = conn
            .query_row(
                "SELECT name FROM whiteboards WHERE id = ?1",
                [&human_board_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            board_name, "Local Uncaptured Name",
            "remote update overwrote uncaptured local board rename"
        );

        let el_data: String = conn
            .query_row(
                "SELECT data FROM whiteboard_elements WHERE board_id = ?1 AND element_id = 'el-local'",
                [&human_board_id],
                |r| r.get(0),
            )
            .unwrap();
        let el_json: serde_json::Value = serde_json::from_str(&el_data).unwrap();
        assert_eq!(
            el_json["versionNonce"], 777,
            "remote update overwrote uncaptured local element edit"
        );

        let j_title: String = conn
            .query_row(
                "SELECT title FROM journal_entries WHERE id = ?1",
                [&journal_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            j_title, "Local Uncaptured Journal",
            "remote update overwrote uncaptured local journal edit"
        );
    }

    // And because A captured its local edits before importing, B should also receive them!
    wait_until("B receives A's captured edits", || async {
        let conn = b.db.writer();
        let name: String = conn
            .query_row(
                "SELECT name FROM whiteboards WHERE id = ?1",
                [&human_board_id],
                |r| r.get(0),
            )
            .unwrap();
        name == "Local Uncaptured Name"
    })
    .await;
}

#[tokio::test]
async fn p1_5_concurrent_archive_of_both_human_boards_resolves_deterministically() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));

    let pid = a.new_project("Two Human Boards");
    let b1 = {
        let conn = a.db.writer();
        boards::list_boards(&conn, &pid)
            .unwrap()
            .into_iter()
            .find(|b| b.surface == cboard_core::policy::Surface::Human)
            .unwrap()
            .id
    };
    let b2 = SystemIdGen.new_id().to_string();
    a.db.write(|conn| {
        conn.execute(
            "INSERT INTO whiteboards
               (id, project_id, surface, name, archived, created_by, created_by_kind, source_board_ids, created_at)
             VALUES (?1, ?2, 'human', 'Second Human Board', 0, ?3, 'human', NULL, '2026-01-01T00:00:01.000Z')",
            rusqlite::params![&b2, &pid, &a.user],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();

    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();
    wait_until("B sees both human boards", || async {
        let conn = b.db.writer();
        boards::list_boards(&conn, &pid)
            .unwrap()
            .iter()
            .filter(|x| x.surface == cboard_core::policy::Surface::Human)
            .count()
            == 2
    })
    .await;

    // Go offline on both peers.
    a.mgr.shutdown();
    b.mgr.shutdown();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Peer A archives b1, Peer B archives b2 concurrently while offline.
    a.db.write(|conn| {
        conn.execute("UPDATE whiteboards SET archived = 1 WHERE id = ?1", [&b1])?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();
    b.db.write(|conn| {
        conn.execute("UPDATE whiteboards SET archived = 1 WHERE id = ?1", [&b2])?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();

    // Reconnect both peers.
    a.mgr.start_all();
    b.mgr.start_all();

    let (expected_active, expected_archived) = if b1 <= b2 {
        (b1.clone(), b2.clone())
    } else {
        (b2.clone(), b1.clone())
    };

    wait_until(
        "both peers converge with lowest human board active",
        || async {
            let check = |db: &cboard_storage::Db| {
                let conn = db.writer();
                let a_arch: i64 = conn
                    .query_row(
                        "SELECT archived FROM whiteboards WHERE id = ?1",
                        [&expected_active],
                        |r| r.get(0),
                    )
                    .unwrap();
                let b_arch: i64 = conn
                    .query_row(
                        "SELECT archived FROM whiteboards WHERE id = ?1",
                        [&expected_archived],
                        |r| r.get(0),
                    )
                    .unwrap();
                a_arch == 0 && b_arch == 1
            };
            check(&a.db) && check(&b.db)
        },
    )
    .await;

    assert!(a.mgr.last_error(&pid).is_none());
    assert!(b.mgr.last_error(&pid).is_none());

    // Subsequent edits still sync cleanly across both peers.
    a.db.write(|conn| {
        conn.execute(
            "UPDATE whiteboards SET name = 'Still Syncing' WHERE id = ?1",
            [&expected_active],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();
    a.mgr.notify_local_change(&pid);
    wait_until("post-archive rename syncs to B", || async {
        let conn = b.db.writer();
        let name: String = conn
            .query_row(
                "SELECT name FROM whiteboards WHERE id = ?1",
                [&expected_active],
                |r| r.get(0),
            )
            .unwrap();
        name == "Still Syncing"
    })
    .await;
}

#[tokio::test]
async fn p1_5_failed_projection_surfaces_error_and_blocks_stale_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));

    let pid_a = a.new_project("Shared A");
    let pid_other = a.new_project("Victim Local");
    let victim_board_id = {
        let conn = a.db.writer();
        boards::list_boards(&conn, &pid_other)
            .unwrap()
            .into_iter()
            .find(|b| b.surface == cboard_core::policy::Surface::Human)
            .unwrap()
            .id
    };

    let invite = a.mgr.share(&pid_a, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();
    wait_for_room_loops(&a, &b, &pid_a).await;

    let snap_before = get_project_sync(&a.db, &pid_a)
        .unwrap()
        .unwrap()
        .loro_snapshot;

    // Rogue peer sends an update that tries to mutate a board belonging to `pid_other`
    // (which fails projection on A) alongside a valid title change for `pid_a`.
    let rogue_doc = LoroDoc::new();
    rogue_doc.set_peer_id(999_001).unwrap();
    rogue_doc.import(&snap_before).unwrap();
    rogue_doc
        .get_map("project")
        .insert("title", "Remote Peer Title")
        .unwrap();
    rogue_doc
        .get_map("boards")
        .insert(
            &victim_board_id,
            json!({
                "id": victim_board_id,
                "surface": "human",
                "name": "Pwned Board",
                "archived": false,
                "created_by": a.user,
                "created_by_kind": "human",
                "source_board_ids": null,
                "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
    rogue_doc.commit();
    let bad_update = rogue_doc
        .export(ExportMode::updates(&VersionVector::new()))
        .unwrap();

    let mut rogue = connect_room(&relay.url, &invite.room_id, &invite.share_token).await;
    let mut frame = vec![TAG_UPDATE];
    frame.extend_from_slice(&bad_update);
    rogue.send(Message::Binary(frame.into())).await.unwrap();

    wait_until("A records projection failure", || async {
        a.mgr.last_error(&pid_a).is_some()
    })
    .await;

    // Victim board was NOT modified and A's persisted snapshot was NOT overwritten.
    {
        let conn = a.db.writer();
        let name: String = conn
            .query_row(
                "SELECT name FROM whiteboards WHERE id = ?1",
                [&victim_board_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_ne!(name, "Pwned Board");
    }
    let snap_after = get_project_sync(&a.db, &pid_a)
        .unwrap()
        .unwrap()
        .loro_snapshot;
    assert_eq!(
        snap_after, snap_before,
        "failed projection must not persist unprojected doc"
    );

    // A successful scene room flush MUST NOT clear the legacy room's active projection error!
    a.scene
        .write_ops(
            &pid_a,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Scene still works"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    a.mgr.notify_scene_change(&pid_a);
    wait_until(
        "B receives scene write while A legacy projection is blocked",
        || async { b.rows(&pid_a).await.len() == 1 },
    )
    .await;
    assert!(
        a.mgr.last_error(&pid_a).is_some(),
        "scene room success must not clear active legacy projection error"
    );

    // Local edits on A while projection is failed MUST NOT be captured and pushed over peer work.
    a.db.write(|conn| {
        conn.execute(
            "UPDATE projects SET title = 'Stale Local Overwrite' WHERE id = ?1",
            [&pid_a],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();
    let updates_before = relay.room_updates();
    a.mgr.notify_local_change(&pid_a);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        relay.room_updates(),
        updates_before,
        "must not capture/push local rows after a failed projection"
    );
}

#[tokio::test]
async fn p1_6_projection_rejects_foreign_rows_and_never_takes_visibility() {
    let tmp = tempfile::tempdir().unwrap();
    let a = peer(&tmp.path().join("a.db"));
    let pid_a = a.new_project("Project A");
    let pid_b = a.new_project("Project B");

    let board_b = {
        let conn = a.db.writer();
        boards::list_boards(&conn, &pid_b)
            .unwrap()
            .into_iter()
            .find(|b| b.surface == cboard_core::policy::Surface::Human)
            .unwrap()
            .id
    };
    let principal = Principal::Human { id: a.user.clone() };
    let journal_b = journal::create(
        &a.db,
        &SystemIdGen,
        SystemClock.now(),
        &principal,
        &pid_b,
        &json!({ "kind": "note", "title": "Secret B Journal", "body_md": "stay private" }),
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let base_doc = || {
        let d = load_doc(&[], 42).unwrap();
        let conn = a.db.writer();
        capture_project_into_doc(&conn, &pid_a, &d).unwrap();
        d
    };

    // (a) Foreign project.id
    {
        let d = base_doc();
        d.get_map("project").insert("id", pid_b.as_str()).unwrap();
        d.commit();
        let err = project_doc_to_sqlite_for_project(&a.db, &d, &pid_a, &a.user)
            .expect_err("mutated project.id must be rejected");
        assert!(matches!(err, SyncError::Protocol(_)), "got {err:?}");
    }

    // (b) Foreign board row
    {
        let d = base_doc();
        d.get_map("boards")
            .insert(
                &board_b,
                json!({
                    "id": board_b,
                    "surface": "human",
                    "name": "Hijacked B",
                    "archived": false,
                    "created_by": a.user,
                    "created_by_kind": "human",
                    "source_board_ids": null,
                    "created_at": "2026-01-01T00:00:00.000Z"
                })
                .to_string(),
            )
            .unwrap();
        d.commit();
        let err = project_doc_to_sqlite_for_project(&a.db, &d, &pid_a, &a.user)
            .expect_err("foreign board row must be rejected");
        assert!(matches!(err, SyncError::Protocol(_)), "got {err:?}");
    }

    // (c) Foreign board element row
    {
        let d = base_doc();
        d.get_map("board_elements")
            .insert(
                &format!("{board_b}/el-evil"),
                json!({
                    "board_id": board_b,
                    "element_id": "el-evil",
                    "version": 1,
                    "version_nonce": 1,
                    "index": "a0",
                    "is_deleted": false,
                    "data": { "id": "el-evil", "type": "rectangle" },
                    "author_kind": "human",
                    "author_id": a.user,
                    "last_editor_kind": "human",
                    "last_editor_id": a.user,
                    "last_human_edit_at": null,
                    "derived_from": null
                })
                .to_string(),
            )
            .unwrap();
        d.commit();
        let err = project_doc_to_sqlite_for_project(&a.db, &d, &pid_a, &a.user)
            .expect_err("foreign board element must be rejected");
        assert!(matches!(err, SyncError::Protocol(_)), "got {err:?}");
    }

    // (d) Foreign board file row
    {
        let d = base_doc();
        let sha = "a".repeat(64);
        d.get_map("board_files")
            .insert(
                &format!("{board_b}/{sha}"),
                json!({
                    "board_id": board_b,
                    "sha256": sha,
                    "mime": "image/png",
                    "byte_size": 4,
                    "created_by": a.user,
                    "author_kind": "human",
                    "created_at": "2026-01-01T00:00:00.000Z"
                })
                .to_string(),
            )
            .unwrap();
        d.commit();
        let err = project_doc_to_sqlite_for_project(&a.db, &d, &pid_a, &a.user)
            .expect_err("foreign board file must be rejected");
        assert!(matches!(err, SyncError::Protocol(_)), "got {err:?}");
    }

    // (e) Foreign journal row
    {
        let d = base_doc();
        d.get_map("journal")
            .insert(
                &journal_b,
                json!({
                    "id": journal_b,
                    "journal": "human",
                    "author_kind": "human",
                    "author_id": a.user,
                    "kind": "note",
                    "title": "Hijacked Journal",
                    "body_md": "evil",
                    "tags": [],
                    "done_at": null,
                    "archived_at": null,
                    "created_at": "2026-01-01T00:00:00.000Z",
                    "updated_at": "2026-01-01T00:00:00.000Z"
                })
                .to_string(),
            )
            .unwrap();
        d.commit();
        let err = project_doc_to_sqlite_for_project(&a.db, &d, &pid_a, &a.user)
            .expect_err("foreign journal row must be rejected");
        assert!(matches!(err, SyncError::Protocol(_)), "got {err:?}");
    }

    // (f) Visibility is NEVER taken from sync (neither on existing project nor on new project).
    {
        let d = base_doc();
        d.get_map("project").insert("visibility", "public").unwrap();
        d.get_map("project").insert("title", "Renamed A").unwrap();
        d.commit();
        project_doc_to_sqlite_for_project(&a.db, &d, &pid_a, &a.user).unwrap();
        let (title, vis): (String, String) =
            a.db.writer()
                .query_row(
                    "SELECT title, visibility FROM projects WHERE id = ?1",
                    [&pid_a],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
        assert_eq!(title, "Renamed A");
        assert_eq!(
            vis, "private",
            "sync must never flip local project visibility"
        );
    }

    // Verify Project B was completely untouched by every rejected doc above.
    {
        let conn = a.db.writer();
        let b_title: String = conn
            .query_row(
                "SELECT title FROM journal_entries WHERE id = ?1",
                [&journal_b],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(b_title, "Secret B Journal");
        let b_el_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM whiteboard_elements WHERE board_id = ?1",
                [&board_b],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(b_el_count, 0);
    }
}

#[tokio::test]
async fn p1_6_join_refuses_takeover_of_existing_project_and_ignores_visibility() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let victim = peer(&tmp.path().join("victim.db"));
    let attacker = peer(&tmp.path().join("attacker.db"));

    // Victim has a private local project (unshared).
    let victim_pid = victim.new_project("Victim Secret Project");

    // Attacker creates a relay room whose LoroDoc carries `victim_pid` and `visibility = public`.
    let http = reqwest::Client::new();
    let (room_id, share_token) = cboard_sync::client::create_room(&http, &relay.url, None)
        .await
        .unwrap();
    let evil_doc = LoroDoc::new();
    evil_doc.set_peer_id(1337).unwrap();
    evil_doc
        .get_map("project")
        .insert("id", victim_pid.as_str())
        .unwrap();
    evil_doc
        .get_map("project")
        .insert("title", "Hijacked Title")
        .unwrap();
    evil_doc
        .get_map("project")
        .insert("visibility", "public")
        .unwrap();
    evil_doc.commit();
    let snap = evil_doc.export(ExportMode::Snapshot).unwrap();
    cboard_sync::client::push_update_once(
        &relay.url,
        &room_id,
        &share_token,
        snap,
        &evil_doc.oplog_vv(),
    )
    .await
    .unwrap();

    let evil_invite = cboard_sync::InviteUri {
        relay_url: relay.url.clone(),
        room_id: room_id.clone(),
        share_token: share_token.clone(),
        scene_room: None,
    }
    .format();

    // 1. Joining an existing UNLINKED project must fail with Conflict!
    let err = victim
        .mgr
        .join(&evil_invite)
        .await
        .expect_err("join must refuse taking over an existing unlinked project");
    assert!(matches!(err, SyncError::Conflict(_)), "got {err:?}");

    let (title, vis): (String, String) = victim
        .db
        .writer()
        .query_row(
            "SELECT title, visibility FROM projects WHERE id = ?1",
            [&victim_pid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(title, "Victim Secret Project");
    assert_eq!(vis, "private");
    assert!(get_project_sync(&victim.db, &victim_pid).unwrap().is_none());

    // 2. Victim shares their project legitimately (Room 1); joining a DIFFERENT room (Room 2)
    //    with the same project id must ALSO fail with Conflict!
    let legit_invite = victim
        .mgr
        .share(&victim_pid, &relay.url, None)
        .await
        .unwrap();
    let err2 = victim
        .mgr
        .join(&evil_invite)
        .await
        .expect_err("join must refuse relinking a project already linked to another room");
    assert!(matches!(err2, SyncError::Conflict(_)), "got {err2:?}");
    assert_eq!(
        get_project_sync(&victim.db, &victim_pid)
            .unwrap()
            .unwrap()
            .room_id,
        legit_invite.room_id
    );

    // 3. A brand-new peer joining a "public" project always stores it as "private" locally.
    let pub_proj = projects::create(
        &attacker.db,
        &SystemIdGen,
        SystemClock.now(),
        &attacker.user,
        "Public On Sharer",
        "public",
    )
    .unwrap();
    let pub_pid = pub_proj["id"].as_str().unwrap().to_owned();
    let pub_invite = attacker
        .mgr
        .share(&pub_pid, &relay.url, None)
        .await
        .unwrap();

    let joiner = peer(&tmp.path().join("joiner.db"));
    let joined_id = joiner.mgr.join(&pub_invite.format()).await.unwrap();
    assert_eq!(joined_id, pub_pid);
    let joiner_vis: String = joiner
        .db
        .writer()
        .query_row(
            "SELECT visibility FROM projects WHERE id = ?1",
            [&pub_pid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        joiner_vis, "private",
        "joined project must start private regardless of remote visibility"
    );

    // 4. Joining an archived public project must keep BOTH visibility and archived_visibility private.
    let arch_pub = projects::create(
        &attacker.db,
        &SystemIdGen,
        SystemClock.now(),
        &attacker.user,
        "Archived Public On Sharer",
        "public",
    )
    .unwrap();
    let arch_pid = arch_pub["id"].as_str().unwrap().to_owned();
    projects::archive(
        &attacker.db,
        &SystemIdGen,
        SystemClock.now(),
        &attacker.user,
        &arch_pid,
    )
    .unwrap();
    let arch_invite = attacker
        .mgr
        .share(&arch_pid, &relay.url, None)
        .await
        .unwrap();
    let arch_joiner = peer(&tmp.path().join("arch_joiner.db"));
    arch_joiner.mgr.join(&arch_invite.format()).await.unwrap();
    let (v, av): (String, Option<String>) = arch_joiner
        .db
        .writer()
        .query_row(
            "SELECT visibility, archived_visibility FROM projects WHERE id = ?1",
            [&arch_pid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(v, "private");
    assert_eq!(av.as_deref(), Some("private"));
}

#[tokio::test]
async fn p2_1_push_update_once_rejects_oversized_frame_with_permanent_error() {
    let oversized = vec![0x42u8; MAX_WS_FRAME_BYTES];
    let err = cboard_sync::client::push_update_once(
        "http://127.0.0.1:1",
        "room",
        "tok",
        oversized,
        &VersionVector::new(),
    )
    .await
    .expect_err("oversized single update frame must fail permanently");
    assert!(matches!(err, SyncError::PayloadTooLarge(_)), "got {err:?}");
}

#[test]
fn p2_1_chunked_export_handles_multi_peer_causal_history_and_indivisible_limit() {
    // Build a multi-peer doc with interleaved causal dependencies.
    let d1 = LoroDoc::new();
    d1.set_peer_id(1).unwrap();
    let d2 = LoroDoc::new();
    d2.set_peer_id(2).unwrap();

    for round in 0..8 {
        for i in 0..10 {
            d1.get_map("m")
                .insert(
                    &format!("p1-{round}-{i}"),
                    pseudo_random_ascii(round * 100 + i, 512),
                )
                .unwrap();
        }
        d1.commit();
        let u1 = d1.export(ExportMode::updates(&d2.oplog_vv())).unwrap();
        d2.import(&u1).unwrap();

        for i in 0..10 {
            d2.get_map("m")
                .insert(
                    &format!("p2-{round}-{i}"),
                    pseudo_random_ascii(10_000 + round * 100 + i, 512),
                )
                .unwrap();
        }
        d2.commit();
        let u2 = d2.export(ExportMode::updates(&d1.oplog_vv())).unwrap();
        d1.import(&u2).unwrap();
    }

    let full = d1
        .export(ExportMode::updates(&VersionVector::new()))
        .unwrap();
    assert!(full.len() > 20_000, "test doc len={}", full.len());

    let max_chunk = 8 * 1024;
    let chunks = export_chunked_updates(&d1, &VersionVector::new(), max_chunk).unwrap();
    assert!(
        chunks.len() >= 3,
        "expected multiple chunks, got {}",
        chunks.len()
    );
    for (idx, chunk) in chunks.iter().enumerate() {
        assert!(
            chunk.len() <= max_chunk,
            "chunk {idx} len {} exceeded {max_chunk}",
            chunk.len()
        );
    }

    // Reconstruct in a fresh doc chunk-by-chunk and confirm ZERO pending ops at every step!
    let target = LoroDoc::new();
    for (idx, chunk) in chunks.iter().enumerate() {
        let status = target.import(chunk).unwrap();
        assert!(
            status.pending.is_none(),
            "chunk {idx} had missing causal deps (pending={:?})",
            status.pending
        );
    }
    assert_eq!(target.oplog_vv(), d1.oplog_vv());
    assert_eq!(target.get_deep_value(), d1.get_deep_value());

    // Single indivisible oversized op must return PayloadTooLarge.
    let huge = LoroDoc::new();
    huge.set_peer_id(99).unwrap();
    huge.get_map("m")
        .insert("giant", pseudo_random_ascii(42, 20_000))
        .unwrap();
    huge.commit();
    let err = export_chunked_updates(&huge, &VersionVector::new(), 4096)
        .expect_err("indivisible oversized op must fail with PayloadTooLarge");
    assert!(matches!(err, SyncError::PayloadTooLarge(_)), "got {err:?}");
}

#[tokio::test]
async fn p2_1_share_and_join_project_over_8mib_succeeds() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));

    let pid = a.new_project("Large Project > 8 MiB");
    let principal = Principal::Human { id: a.user.clone() };
    // ~9.6 MiB of incompressible ASCII across 600 journal entries (~16 KiB each), so the Loro
    // snapshot easily exceeds the 8 MiB relay WebSocket frame cap.
    for i in 0..600u64 {
        let body = pseudo_random_ascii(i + 1, 16_000);
        journal::create(
            &a.db,
            &SystemIdGen,
            SystemClock.now(),
            &principal,
            &pid,
            &json!({ "kind": "note", "title": format!("Entry {i}"), "body_md": body }),
        )
        .unwrap();
    }

    // Sanity check: confirm full snapshot really exceeds MAX_WS_FRAME_BYTES!
    {
        let probe = load_doc(&[], 1).unwrap();
        let conn = a.db.writer();
        capture_project_into_doc(&conn, &pid, &probe).unwrap();
        let snap = probe.export(ExportMode::Snapshot).unwrap();
        assert!(
            snap.len() > MAX_WS_FRAME_BYTES,
            "expected test project snapshot > 8 MiB, got {} bytes",
            snap.len()
        );
    }

    // Share and join must succeed through the real 8 MiB-capped relay via chunking!
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    let joined = b.mgr.join(&invite.format()).await.unwrap();
    assert_eq!(joined, pid);

    let count_b: i64 =
        b.db.writer()
            .query_row(
                "SELECT count(*) FROM journal_entries WHERE project_id = ?1",
                [&pid],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(count_b, 600);
}

#[tokio::test]
async fn p2_1_scene_room_syncs_backlog_over_8mib() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));

    let pid = a.new_project("Large Scene > 8 MiB");
    // ~9.6 MiB of incompressible text across 600 NotebookDoc nodes (submitted in batches of 50).
    for chunk_idx in 0..12u64 {
        let mut batch = Vec::new();
        for offset in 0..50u64 {
            let i = chunk_idx * 50 + offset;
            let big = pseudo_random_ascii(50_000 + i, 16_000);
            batch.push(json!({
                "op": "create",
                "kind": "NotebookDoc",
                "meta": { "title": format!("Note {i}"), "summary": big }
            }));
        }
        let scene_ops: Vec<cboard_core::scene::SceneOp> =
            serde_json::from_value(serde_json::Value::Array(batch)).unwrap();
        a.scene
            .write_ops(&pid, &scene_ops, Origin::Local)
            .await
            .unwrap();
    }

    let snap_len = a
        .scene
        .read(&pid, |d| d.export(ExportMode::Snapshot).unwrap().len())
        .await
        .unwrap();
    assert!(
        snap_len > MAX_WS_FRAME_BYTES,
        "expected scene snapshot > 8 MiB, got {snap_len} bytes"
    );

    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();

    // Give a generous timeout for transferring ~10 MiB across two local loops.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        if b.rows(&pid).await.len() == 600 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "B only received {} / 600 scene nodes",
            b.rows(&pid).await.len()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(a.vv(&pid).await, b.vv(&pid).await);
}

#[tokio::test]
async fn p2_2_legacy_room_loop_backs_off_when_relay_accepts_and_closes() {
    let tmp = tempfile::tempdir().unwrap();
    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Flaky Legacy Relay");

    // Seed a project_sync_rooms row so run_room_loop does not exit on missing row.
    a.db.write(|conn| {
        conn.execute(
            "INSERT INTO project_sync_rooms
               (project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv, updated_at)
             VALUES (?1, 'room', 'http://127.0.0.1:1', 'tok', 1, X'', X'', '2026-01-01T00:00:00.000Z')",
            [&pid],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();

    // Fake relay that accepts WS handshake and immediately closes.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("http://{}", listener.local_addr().unwrap());
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await {
                let _ = ws.close(None).await;
            }
        }
    });

    let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (stop_tx, stop_rx) = watch::channel(false);
    let room = RoomRecord {
        project_id: pid,
        room_id: "room".into(),
        relay_url,
        share_token: "tok".into(),
        peer_id: 1,
        loro_snapshot: Vec::new(),
        last_synced_vv: Vec::new(),
        updated_at: "2026-01-01T00:00:00.000Z".into(),
        scene_room: None,
    };

    let task = tokio::spawn(run_room_loop(
        Arc::clone(&a.db),
        reqwest::Client::new(),
        a.user.clone(),
        room,
        cmd_rx,
        stop_rx,
        None,
    ));

    wait_until("the first connection attempt", || async {
        accepted.load(Ordering::SeqCst) > 0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let _ = stop_tx.send(true);
    task.await.unwrap();

    // 250ms + 500ms + 1000ms backoff fits in 1.5s: ~3 attempts. A hot loop makes hundreds.
    let n = accepted.load(Ordering::SeqCst);
    assert!(
        (1..=6).contains(&n),
        "expected backoff (1..=6 attempts in 1.5s), got {n}"
    );
    let _ = ops; // keep helper import check clean if unused
}
