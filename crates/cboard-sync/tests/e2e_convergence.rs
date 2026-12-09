//! End-to-end scene sync through an in-process `cboard-relay` with two peers on TempDir SQLite:
//! share, join, concurrent offline writes, reconnect and live convergence of the scene document;
//! foreign updates and legacy rooms change nothing.

mod common;

use cboard_sync::{
    client::{ws_room_url, InviteUri, TAG_UPDATE},
    get_project_sync,
    scene::SceneRow,
    scene_store::Origin,
};
use common::{ops, peer, start_relay, wait_until};
use futures_util::SinkExt;
use std::time::Duration;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

fn titles(rows: &[SceneRow]) -> Vec<String> {
    let mut t: Vec<String> = rows.iter().map(|r| r.title.clone()).collect();
    t.sort();
    t
}

#[tokio::test]
async fn two_peers_converge_on_concurrent_scene_writes() {
    let tmp = tempfile::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Shared Project");
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Before share"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();

    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    assert_eq!(invite.project_id.as_deref(), Some(pid.as_str()));
    assert_eq!(b.mgr.join(&invite.format()).await.unwrap(), pid);
    assert_eq!(b.rows(&pid).await, a.rows(&pid).await);
    for p in [&a, &b] {
        let room = get_project_sync(&p.db, &pid).unwrap().unwrap();
        assert_eq!(room.doc_kind, "scene");
        assert!(room.is_scene());
    }

    // Offline: both loops stopped, concurrent writes on both peers.
    a.mgr.shutdown();
    b.mgr.shutdown();
    tokio::time::sleep(Duration::from_millis(100)).await;
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Offline A"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    b.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Offline B"}}]"#),
            Origin::Agent,
        )
        .await
        .unwrap();

    // Reconnect: each loop pushes its backlog on connect.
    a.mgr.start_all();
    b.mgr.start_all();
    wait_until("offline writes converge", || async {
        let (ra, rb) = (a.rows(&pid).await, b.rows(&pid).await);
        ra == rb && ra.len() == 3
    })
    .await;
    assert_eq!(
        titles(&a.rows(&pid).await),
        ["Before share", "Offline A", "Offline B"]
    );
    assert_eq!(a.scene_node_rows(&pid), b.scene_node_rows(&pid));

    // Live: concurrent writes while both loops run, announced with notify_local_change.
    let (live_a, live_b) = (
        ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Live A"}}]"#),
        ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Live B"}}]"#),
    );
    let (wa, wb) = tokio::join!(
        a.scene.write_ops(&pid, &live_a, Origin::Local),
        b.scene.write_ops(&pid, &live_b, Origin::Local)
    );
    wa.unwrap();
    wb.unwrap();
    a.mgr.notify_local_change(&pid);
    b.mgr.notify_local_change(&pid);
    wait_until("live writes converge", || async {
        let (ra, rb) = (a.rows(&pid).await, b.rows(&pid).await);
        ra == rb && ra.len() == 5
    })
    .await;
    assert_eq!(a.vv(&pid).await, b.vv(&pid).await);
    assert_eq!(a.scene_node_rows(&pid), b.scene_node_rows(&pid));
}

#[tokio::test]
async fn foreign_updates_from_the_relay_change_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Guarded");
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Kept"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();
    // A first write gives B an oplog to compare.
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Second"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    a.mgr.notify_local_change(&pid);
    wait_until("B receives the second write", || async {
        b.rows(&pid).await.len() == 2
    })
    .await;
    let before = (
        b.vv(&pid).await,
        b.count("project_crdt_oplog", &pid),
        b.scene_node_rows(&pid),
    );

    // A room member sends a legacy-format (pre-scene) document update and garbage.
    let legacy = loro::LoroDoc::new();
    legacy
        .get_map("project")
        .insert("id", pid.as_str())
        .unwrap();
    legacy.get_map("boards").insert("b1", "{}").unwrap();
    legacy.commit();
    let legacy_update = legacy.export(loro::ExportMode::Snapshot).unwrap();
    let inv = InviteUri::parse(&invite.format()).unwrap();
    let mut req = ws_room_url(&inv.relay_url, &inv.room_id)
        .unwrap()
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", inv.share_token)).unwrap(),
    );
    let (mut rogue, _) = connect_async(req).await.unwrap();
    let mut frame = vec![TAG_UPDATE];
    frame.extend_from_slice(&legacy_update);
    rogue.send(Message::Binary(frame.into())).await.unwrap();
    rogue
        .send(Message::Binary(vec![TAG_UPDATE, 0xde, 0xad].into()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let after = (
        b.vv(&pid).await,
        b.count("project_crdt_oplog", &pid),
        b.scene_node_rows(&pid),
    );
    assert_eq!(after, before, "a foreign update must not change B");

    // B still syncs afterwards.
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Third"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    a.mgr.notify_local_change(&pid);
    wait_until("B keeps syncing", || async {
        b.rows(&pid).await.len() == 3
    })
    .await;
}

#[tokio::test]
async fn legacy_rooms_are_not_joined_and_re_share_replaces_the_link() {
    use std::sync::{Arc, Mutex};
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    let tmp = tempfile::TempDir::new().unwrap();
    let a = peer(&tmp.path().join("a.db"));
    let legacy_pid = a.new_project("Old share");
    let scene_pid = a.new_project("New share");

    // A fake relay that records which room paths are dialled.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fake_url = format!("http://{}", listener.local_addr().unwrap());
    let dialled = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&dialled);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let cb = |req: &Request, res: Response| {
                    seen.lock().unwrap().push(req.uri().path().to_owned());
                    Ok(res)
                };
                if let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, cb).await {
                    use futures_util::StreamExt;
                    while let Some(Ok(_)) = ws.next().await {}
                }
            });
        }
    });
    {
        let conn = a.db.writer();
        // Written as cboard 0.3.0 did: no doc_kind, so the 0004 default 'legacy' applies.
        conn.execute(
            "INSERT INTO project_sync_rooms(project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv)
             VALUES (?1, 'room-legacy', ?2, 'tok', 7, X'0102', X'')",
            [&legacy_pid, &fake_url],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO project_sync_rooms(project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv, doc_kind)
             VALUES (?1, 'room-scene', ?2, 'tok', 8, X'', X'', 'scene')",
            [&scene_pid, &fake_url],
        )
        .unwrap();
    }
    let legacy = get_project_sync(&a.db, &legacy_pid).unwrap().unwrap();
    assert_eq!(legacy.doc_kind, "legacy");
    assert!(!legacy.is_scene());

    a.mgr.start_all();
    a.mgr.spawn_room(legacy.clone());
    wait_until("the scene room is dialled", || async {
        dialled
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.ends_with("/room-scene"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !dialled
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("room-legacy")),
        "a legacy room must never be joined"
    );
    a.mgr.shutdown();

    // An old invite (no project id) cannot be joined.
    let old_invite = "cboard://join?relay=http://127.0.0.1:1&room=r&token=t";
    let err = a.mgr.join(old_invite).await.unwrap_err();
    assert!(err.to_string().contains("re-share"), "{err}");

    // Re-sharing moves the project to a new scene room and keeps the old snapshot bytes.
    let relay = start_relay(tmp.path()).await;
    let invite = a.mgr.share(&legacy_pid, &relay.url, None).await.unwrap();
    assert_ne!(invite.room_id, "room-legacy");
    let room = get_project_sync(&a.db, &legacy_pid).unwrap().unwrap();
    assert!(room.is_scene());
    assert_eq!(room.room_id, invite.room_id);
    let snap: Vec<u8> =
        a.db.writer()
            .query_row(
                "SELECT loro_snapshot FROM project_sync_rooms WHERE project_id = ?1",
                [&legacy_pid],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(snap, vec![1, 2]);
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
