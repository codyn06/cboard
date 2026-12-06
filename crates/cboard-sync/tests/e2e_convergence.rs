//! End-to-end offline + live convergence test:
//! Spins up an in-process `cboard-relay` + two independent SQLite DBs (`peer_a`, `peer_b`):
//! 1. `peer_a` creates a project with a board element, image blob, and journal entry, then shares it.
//! 2. `peer_b` joins the project via the invite URI and receives the initial state + blob.
//! 3. Both peers make concurrent **offline** edits to the board and journal (no active sync loops).
//! 4. Both peers reconnect via `SyncManager::start_all()`.
//! 5. Assert both SQLite databases automatically converge to the exact same merged state with zero
//!    lost edits and zero manual pulls.

use cboard_core::{
    board::wire_element,
    seams::{Clock, IdGen, SystemClock, SystemIdGen},
};
use cboard_relay::{build_router, serve, RelayConfig};
use cboard_storage::{access::Principal, boards, journal, migrate::migrate, projects, users, Db};
use cboard_sync::{join_project, share_project, SyncManager};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::sync::oneshot;

fn init_peer_db(path: &std::path::Path) -> (Arc<Db>, String) {
    let db = Arc::new(Db::open(path).unwrap());
    migrate(&db).unwrap();
    let user_id = SystemIdGen.new_id().to_string();
    db.write(|conn| users::create(conn, SystemClock.now(), &user_id, None, Some("You")))
        .unwrap();
    (db, user_id)
}

fn board_elements_map(db: &Db, board_id: &str) -> BTreeMap<String, serde_json::Value> {
    let conn = db.writer();
    let mut stmt = conn
        .prepare("SELECT element_id, data FROM whiteboard_elements WHERE board_id = ?1 ORDER BY element_id")
        .unwrap();
    stmt.query_map([board_id], |r| {
        let id: String = r.get(0)?;
        let data: String = r.get(1)?;
        Ok((id, serde_json::from_str(&data).unwrap()))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

fn journal_titles_map(db: &Db, project_id: &str) -> BTreeMap<String, String> {
    let conn = db.writer();
    let mut stmt = conn
        .prepare("SELECT id, title FROM journal_entries WHERE project_id = ?1 ORDER BY id")
        .unwrap();
    stmt.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn e2e_offline_and_live_convergence_across_two_peers() {
    let tmp = tempfile::tempdir().unwrap();

    // 0. Start in-process cboard-relay
    let relay_app = build_router(RelayConfig {
        db_path: tmp.path().join("relay.db"),
        admin_key: None,
    })
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_addr = listener.local_addr().unwrap();
    let relay_url = format!("http://{relay_addr}");
    let (relay_stop_tx, relay_stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, relay_app, async move {
            let _ = relay_stop_rx.await;
        })
        .await;
    });

    // 1. Initialize peer_a and peer_b with independent SQLite databases
    let (db_a, user_a) = init_peer_db(&tmp.path().join("peer_a.db"));
    let (db_b, user_b) = init_peer_db(&tmp.path().join("peer_b.db"));

    let proj = projects::create(
        &db_a,
        &SystemIdGen,
        SystemClock.now(),
        &user_a,
        "Shared Project",
        "private",
    )
    .unwrap();
    let project_id = proj["id"].as_str().unwrap().to_owned();
    let human_board_id = {
        let conn = db_a.writer();
        boards::list_boards(&conn, &project_id)
            .unwrap()
            .into_iter()
            .find(|b| b.surface == cboard_core::policy::Surface::Human)
            .unwrap()
            .id
    };

    // Add initial element, image blob, and journal entry on peer_a
    let init_el = wire_element(&json!({
        "id": "el-init",
        "type": "rectangle",
        "version": 1,
        "versionNonce": 100,
        "index": "a0",
        "isDeleted": false
    }))
    .unwrap();
    db_a.write(|conn| {
        boards::apply_ops(
            conn,
            SystemClock.now(),
            &human_board_id,
            &user_a,
            "op-init",
            &[init_el],
        )
    })
    .unwrap();

    let png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
    let png_sha = format!("{:x}", Sha256::digest(&png));
    db_a.write(|conn| {
        boards::write_file(
            conn,
            SystemClock.now(),
            &human_board_id,
            &png_sha,
            "image/png",
            &png,
            &user_a,
        )
    })
    .unwrap();

    let principal_a = Principal::Human { id: user_a.clone() };
    journal::create(
        &db_a,
        &SystemIdGen,
        SystemClock.now(),
        &principal_a,
        &project_id,
        &json!({ "kind": "note", "title": "Initial note", "body_md": "Created before share" }),
    )
    .unwrap();

    // Add a pre-share graph node on peer_a to verify pre-existing graph data syncs with exact UUIDs
    let agent_id = SystemIdGen.new_id().to_string();
    let scopes = vec![
        "graph:read".to_owned(),
        "graph:contribute".to_owned(),
        "graph:context".to_owned(),
    ];
    let contributor = cboard_storage::graph::contributions::Contributor {
        project_id: &project_id,
        actor_id: &agent_id,
        scopes: &scopes,
        can_publish: true,
    };
    let pre_share_receipt = cboard_storage::graph::contributions::submit_contribution(
        &db_a,
        SystemClock.now(),
        &SystemIdGen as &dyn IdGen,
        &contributor,
        &json!({
            "contributionId": "contrib-preshare-1",
            "nodes": [{
                "ref": "q-pre",
                "type": "question",
                "title": "Pre-share architecture question",
                "body": "Must survive initial share with exact UUID preserved.",
                "status": "open",
                "derivation": "extracted",
                "provenance": [{ "kind": "url", "ref": "https://example.com/pre-share" }]
            }]
        }),
    )
    .unwrap();
    assert_eq!(pre_share_receipt["status"], "applied");
    let pre_share_node_id = pre_share_receipt["nodeIds"][0].as_str().unwrap().to_owned();

    // 2. peer_a shares -> peer_b joins
    let invite = share_project(&db_a, &project_id, &relay_url, None)
        .await
        .unwrap();
    let joined_id = join_project(&db_b, &invite.format(), &user_b)
        .await
        .unwrap();
    assert_eq!(joined_id, project_id);

    // Verify peer_b received initial element, journal entry, blob, and pre-share graph node with EXACT UUID
    assert!(board_elements_map(&db_b, &human_board_id).contains_key("el-init"));
    assert_eq!(journal_titles_map(&db_b, &project_id).len(), 1);
    let blob_b = {
        let conn = db_b.writer();
        boards::read_file(&conn, &human_board_id, &png_sha)
            .unwrap()
            .unwrap()
    };
    assert_eq!(blob_b.data, png);
    {
        let conn = db_b.writer();
        let reader = cboard_storage::graph::read::Reader::new(&conn, &project_id, true).unwrap();
        let node_b = reader.get_node(&pre_share_node_id, None, false).unwrap();
        assert_eq!(node_b["node"]["id"], pre_share_node_id);
        assert_eq!(node_b["node"]["title"], "Pre-share architecture question");
    }

    // 3. OFFLINE concurrent edits on BOTH peers (no SyncManager running yet)
    let el_a = wire_element(&json!({
        "id": "el-from-a",
        "type": "ellipse",
        "version": 1,
        "versionNonce": 201,
        "index": "a1",
        "isDeleted": false
    }))
    .unwrap();
    db_a.write(|conn| {
        boards::apply_ops(
            conn,
            SystemClock.now(),
            &human_board_id,
            &user_a,
            "op-offline-a",
            &[el_a],
        )
    })
    .unwrap();
    journal::create(
        &db_a,
        &SystemIdGen,
        SystemClock.now(),
        &principal_a,
        &project_id,
        &json!({ "kind": "did", "title": "Offline edit A", "body_md": "Made on peer A offline" }),
    )
    .unwrap();

    let el_b = wire_element(&json!({
        "id": "el-from-b",
        "type": "diamond",
        "version": 1,
        "versionNonce": 302,
        "index": "a2",
        "isDeleted": false
    }))
    .unwrap();
    db_b.write(|conn| {
        boards::apply_ops(
            conn,
            SystemClock.now(),
            &human_board_id,
            &user_b,
            "op-offline-b",
            &[el_b],
        )
    })
    .unwrap();
    let principal_b = Principal::Human { id: user_b.clone() };
    journal::create(
        &db_b,
        &SystemIdGen,
        SystemClock.now(),
        &principal_b,
        &project_id,
        &json!({ "kind": "idea", "title": "Offline edit B", "body_md": "Made on peer B offline" }),
    )
    .unwrap();

    // Concurrent offline revisions to the SAME graph node (`pre_share_node_id`) on both peers
    // (different timestamps + contributionIds) to verify deterministic head convergence.
    let offline_rev_a = cboard_storage::graph::contributions::submit_contribution(
        &db_a,
        cboard_core::time::Timestamp::from_unix_ms(1_800_000_001_000),
        &SystemIdGen as &dyn IdGen,
        &contributor,
        &json!({
            "contributionId": "contrib-offline-rev-a",
            "revisions": [{
                "nodeId": pre_share_node_id,
                "expectedRevision": 1,
                "title": "Revised offline by A",
                "provenance": [{ "kind": "url", "ref": "https://example.com/rev-a" }]
            }]
        }),
    )
    .unwrap();
    assert_eq!(offline_rev_a["status"], "applied", "{offline_rev_a}");

    let offline_rev_b = cboard_storage::graph::contributions::submit_contribution(
        &db_b,
        cboard_core::time::Timestamp::from_unix_ms(1_800_000_002_000),
        &SystemIdGen as &dyn IdGen,
        &contributor,
        &json!({
            "contributionId": "contrib-offline-rev-b",
            "revisions": [{
                "nodeId": pre_share_node_id,
                "expectedRevision": 1,
                "title": "Revised offline by B (canonical newer)",
                "provenance": [{ "kind": "url", "ref": "https://example.com/rev-b" }]
            }]
        }),
    )
    .unwrap();
    assert_eq!(offline_rev_b["status"], "applied", "{offline_rev_b}");

    // 4. Both peers reconnect via SyncManager (automatic background catch-up, zero manual pulls)
    let mgr_a = SyncManager::new(Arc::clone(&db_a), user_a.clone(), None);
    let mgr_b = SyncManager::new(Arc::clone(&db_b), user_b.clone(), None);
    mgr_a.start_all();
    mgr_b.start_all();

    // Wait up to 5s for convergence
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let els_a = board_elements_map(&db_a, &human_board_id);
        let els_b = board_elements_map(&db_b, &human_board_id);
        let j_a = journal_titles_map(&db_a, &project_id);
        let j_b = journal_titles_map(&db_b, &project_id);
        if els_a.len() == 3 && els_b.len() == 3 && j_a.len() == 3 && j_b.len() == 3 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "peers did not converge in time: els_a={}, els_b={}, j_a={}, j_b={}",
            els_a.len(),
            els_b.len(),
            j_a.len(),
            j_b.len()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 5. Assert exact merged state on both SQLite databases
    let els_a = board_elements_map(&db_a, &human_board_id);
    let els_b = board_elements_map(&db_b, &human_board_id);
    assert_eq!(els_a, els_b);
    assert!(els_a.contains_key("el-init"));
    assert!(els_a.contains_key("el-from-a"));
    assert!(els_a.contains_key("el-from-b"));

    let j_a = journal_titles_map(&db_a, &project_id);
    let j_b = journal_titles_map(&db_b, &project_id);
    assert_eq!(j_a, j_b);
    let titles: Vec<&str> = j_a.values().map(String::as_str).collect();
    assert!(titles.contains(&"Initial note"));
    assert!(titles.contains(&"Offline edit A"));
    assert!(titles.contains(&"Offline edit B"));

    // Assert deterministic canonical head convergence on `pre_share_node_id` across both peers!
    {
        let conn_a = db_a.writer();
        let conn_b = db_b.writer();
        let head_a = cboard_storage::graph::read::Reader::new(&conn_a, &project_id, true)
            .unwrap()
            .get_node(&pre_share_node_id, None, false)
            .unwrap();
        let head_b = cboard_storage::graph::read::Reader::new(&conn_b, &project_id, true)
            .unwrap()
            .get_node(&pre_share_node_id, None, false)
            .unwrap();
        assert_eq!(
            head_a["node"]["title"],
            "Revised offline by B (canonical newer)"
        );
        assert_eq!(head_a["node"]["title"], head_b["node"]["title"]);
    }

    // 6. Live push via `notify_local_change` (updating an existing element, uploading a new live
    //    blob, and submitting a follow-up graph contribution referencing `pre_share_node_id`)
    let live_png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 9, 8, 7, 6];
    let live_png_sha = format!("{:x}", Sha256::digest(&live_png));
    db_a.write(|conn| {
        boards::write_file(
            conn,
            SystemClock.now(),
            &human_board_id,
            &live_png_sha,
            "image/png",
            &live_png,
            &user_a,
        )
    })
    .unwrap();
    let el_init_v2 = wire_element(&json!({
        "id": "el-init",
        "type": "rectangle",
        "version": 2,
        "versionNonce": 999,
        "index": "a0",
        "isDeleted": false
    }))
    .unwrap();
    db_a.write(|conn| {
        boards::apply_ops(
            conn,
            SystemClock.now(),
            &human_board_id,
            &user_a,
            "op-live-update",
            &[el_init_v2],
        )
    })
    .unwrap();

    let contrib_payload = json!({
        "contributionId": "contrib-sync-1",
        "nodes": [{
            "ref": "dec-1",
            "type": "decision",
            "title": "Synced CRDT decision",
            "body": "Propagated live through exact-UUID Loro graph sync.",
            "status": "accepted",
            "derivation": "extracted",
            "provenance": [{ "kind": "url", "ref": "https://example.com/sync-test" }]
        }],
        "edges": [{
            "type": "answers",
            "from": "dec-1",
            "to": pre_share_node_id,
            "provenance": [{ "kind": "url", "ref": "https://example.com/sync-test" }]
        }]
    });
    let receipt = cboard_storage::graph::contributions::submit_contribution(
        &db_a,
        SystemClock.now(),
        &SystemIdGen as &dyn IdGen,
        &contributor,
        &contrib_payload,
    )
    .unwrap();
    assert_eq!(receipt["status"], "applied", "receipt={receipt}");
    let dec_node_id = receipt["nodeIds"][0].as_str().unwrap().to_owned();
    let ans_edge_id = receipt["edgeIds"][0].as_str().unwrap().to_owned();
    mgr_a.notify_local_change(&project_id);

    let live_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let els_b = board_elements_map(&db_b, &human_board_id);
        let nonce_ok = els_b
            .get("el-init")
            .and_then(|v| v["versionNonce"].as_i64())
            == Some(999);
        let graph_ok = {
            let conn = db_b.writer();
            let reader =
                cboard_storage::graph::read::Reader::new(&conn, &project_id, true).unwrap();
            let res = reader
                .query_graph(&cboard_storage::graph::read::GraphQuery {
                    text: Some("Propagated".to_owned()),
                    ..Default::default()
                })
                .unwrap();
            let node_match = res["nodes"].as_array().is_some_and(|n| {
                n.len() == 1 && n[0]["id"] == dec_node_id && n[0]["title"] == "Synced CRDT decision"
            });
            let edge_match: bool = conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM graph_edges WHERE project_id = ?1 AND id = ?2 AND from_id = ?3 AND to_id = ?4)",
                    rusqlite::params![&project_id, &ans_edge_id, &dec_node_id, &pre_share_node_id],
                    |r| r.get(0),
                )
                .unwrap();
            node_match && edge_match
        };
        let live_blob_ok = {
            let conn = db_b.writer();
            boards::read_file(&conn, &human_board_id, &live_png_sha)
                .unwrap()
                .is_some_and(|f| f.data == live_png)
        };
        if nonce_ok && graph_ok && live_blob_ok {
            break;
        }
        assert!(
            tokio::time::Instant::now() < live_deadline,
            "live update/graph/blob did not converge: nonce_ok={nonce_ok}, graph_ok={graph_ok}, live_blob_ok={live_blob_ok}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    mgr_a.shutdown();
    mgr_b.shutdown();
    let _ = relay_stop_tx.send(());
}

#[tokio::test]
async fn join_archived_project_preserves_whiteboard_blobs() {
    let tmp = tempfile::tempdir().unwrap();
    let relay_app = build_router(RelayConfig {
        db_path: tmp.path().join("relay.db"),
        admin_key: None,
    })
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("http://{}", listener.local_addr().unwrap());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, relay_app, async move {
            let _ = stop_rx.await;
        })
        .await;
    });

    let (db_a, user_a) = init_peer_db(&tmp.path().join("arch_a.db"));
    let (db_b, user_b) = init_peer_db(&tmp.path().join("arch_b.db"));

    let proj = projects::create(
        &db_a,
        &SystemIdGen,
        SystemClock.now(),
        &user_a,
        "Archived With Blob",
        "private",
    )
    .unwrap();
    let project_id = proj["id"].as_str().unwrap().to_owned();
    let board_id = {
        let conn = db_a.writer();
        boards::list_boards(&conn, &project_id)
            .unwrap()
            .into_iter()
            .find(|b| b.surface == cboard_core::policy::Surface::Human)
            .unwrap()
            .id
    };

    let png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 7, 7, 7, 7];
    let sha = format!("{:x}", Sha256::digest(&png));
    db_a.write(|conn| {
        boards::write_file(
            conn,
            SystemClock.now(),
            &board_id,
            &sha,
            "image/png",
            &png,
            &user_a,
        )
    })
    .unwrap();

    projects::archive(&db_a, &SystemIdGen, SystemClock.now(), &user_a, &project_id).unwrap();

    let invite = share_project(&db_a, &project_id, &relay_url, None)
        .await
        .unwrap();
    let joined_id = join_project(&db_b, &invite.format(), &user_b)
        .await
        .unwrap();
    assert_eq!(joined_id, project_id);

    let conn_b = db_b.writer();
    let blob = boards::read_file(&conn_b, &board_id, &sha)
        .unwrap()
        .expect("archived project blob must be preserved on join");
    assert_eq!(blob.data, png);
    let archived_at: Option<String> = conn_b
        .query_row(
            "SELECT archived_at FROM projects WHERE id = ?1",
            [&project_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(archived_at.is_some());

    let _ = stop_tx.send(());
}

#[tokio::test]
async fn pull_initial_snapshot_rejects_truncated_disconnect() {
    use futures_util::SinkExt;
    use loro::{ExportMode, LoroDoc};
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    // Build a 2-op LoroDoc: send only op1 as TAG_UPDATE, advertise full VV (op1+op2) in TAG_VV,
    // then close the socket immediately to simulate a truncated/mid-stream disconnect.
    let full = LoroDoc::new();
    full.get_map("project").insert("id", "p1").unwrap();
    full.commit();
    let vv1 = full.oplog_vv();
    let partial_bytes = full.export(ExportMode::Snapshot).unwrap();
    full.get_map("project").insert("title", "Full").unwrap();
    full.commit();
    let full_vv = full.oplog_vv();
    assert!(!vv1.includes_vv(&full_vv));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            if let Ok(mut ws) = accept_async(stream).await {
                let mut vv_frame = vec![cboard_sync::client::TAG_VV];
                vv_frame.extend_from_slice(&full_vv.encode());
                let _ = ws.send(Message::Binary(vv_frame.into())).await;
                let mut upd_frame = vec![cboard_sync::client::TAG_UPDATE];
                upd_frame.extend_from_slice(&partial_bytes);
                let _ = ws.send(Message::Binary(upd_frame.into())).await;
                let _ = ws.close(None).await;
            }
        }
    });

    let res =
        cboard_sync::client::pull_initial_snapshot(&format!("http://{addr}"), "room1", "tok").await;
    assert!(
        res.is_err(),
        "truncated snapshot before covering relay_vv must return Err"
    );
}
