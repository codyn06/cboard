//! Scene sync through each project's scene room, next to the unchanged legacy room: share,
//! join, concurrent offline and live writes converge; foreign updates change nothing; legacy and
//! scene rooms both sync one project; old invites join the legacy room only. In-process relay,
//! TempDir SQLite.

mod common;

use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_sync::{
    client::TAG_UPDATE, get_project_sync, scene::SceneRow, scene_room::get_scene_room,
    scene_store::Origin,
};
use common::{connect_room, ops, peer, start_relay, wait_until, Peer};
use futures_util::SinkExt;
use serde_json::json;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

fn titles(rows: &[SceneRow]) -> Vec<String> {
    let mut t: Vec<String> = rows.iter().map(|r| r.title.clone()).collect();
    t.sort();
    t
}

#[tokio::test]
async fn two_peers_converge_on_concurrent_scene_writes() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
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
    let scene_room = invite
        .scene_room
        .clone()
        .expect("a share creates a scene room");
    assert_ne!(scene_room.room_id, invite.room_id);
    assert_eq!(b.mgr.join(&invite.format()).await.unwrap(), pid);
    for p in [&a, &b] {
        let room = get_scene_room(&p.db, &pid).unwrap().unwrap();
        assert_eq!(room.room_id, scene_room.room_id);
        assert_eq!(room.relay_url, relay.url);
        let legacy = get_project_sync(&p.db, &pid).unwrap().unwrap();
        assert_eq!(legacy.scene_room.as_ref(), Some(&scene_room));
    }
    wait_until("B receives the shared scene", || async {
        b.rows(&pid).await == a.rows(&pid).await
    })
    .await;
    assert_eq!(titles(&b.rows(&pid).await), ["Before share"]);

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

    // Live: concurrent writes while both loops run, announced with notify_scene_change.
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
    a.mgr.notify_scene_change(&pid);
    b.mgr.notify_scene_change(&pid);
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
    let tmp = cboard_testdir::TempDir::new().unwrap();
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
    a.mgr.notify_scene_change(&pid);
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
    let scene_room = invite.scene_room.clone().unwrap();
    let rejected = b.scene.rejected_remote_imports();
    let mut rogue = connect_room(&relay.url, &scene_room.room_id, &scene_room.share_token).await;
    let mut frame = vec![TAG_UPDATE];
    frame.extend_from_slice(&legacy_update);
    rogue.send(Message::Binary(frame.into())).await.unwrap();
    // Garbage never reaches B: the relay drops what is not a Loro update.
    rogue
        .send(Message::Binary(vec![TAG_UPDATE, 0xde, 0xad].into()))
        .await
        .unwrap();
    wait_until("B rejects the foreign update", || async {
        b.scene.rejected_remote_imports() > rejected
    })
    .await;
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
    a.mgr.notify_scene_change(&pid);
    wait_until("B keeps syncing", || async {
        b.rows(&pid).await.len() == 3
    })
    .await;
}

#[tokio::test]
async fn legacy_and_scene_rooms_both_sync_for_the_same_project() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Both rooms");
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();

    // A graph contribution (legacy room) and a scene write (scene room) on A.
    let receipt = graph_question(&a, &pid, "Which room carries the graph?");
    assert_eq!(receipt["status"], "applied", "{receipt}");
    let node_id = receipt["nodeIds"][0].as_str().unwrap().to_owned();
    a.mgr.notify_local_change(&pid);
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Scene note"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    a.mgr.notify_scene_change(&pid);

    wait_until("graph node and scene write reach B", || async {
        let graph = {
            let conn = b.db.writer();
            cboard_storage::graph::read::Reader::new(&conn, &pid, true)
                .unwrap()
                .get_node(&node_id, None, false)
                .is_ok_and(|n| n["node"]["title"] == "Which room carries the graph?")
        };
        graph && titles(&b.rows(&pid).await) == ["Scene note"]
    })
    .await;
    assert_eq!(a.rows(&pid).await, b.rows(&pid).await);
}

fn graph_question(p: &Peer, pid: &str, title: &str) -> serde_json::Value {
    let actor = SystemIdGen.new_id().to_string();
    let scopes = vec!["graph:read".to_owned(), "graph:contribute".to_owned()];
    let contributor = cboard_storage::graph::contributions::Contributor {
        project_id: pid,
        actor_id: &actor,
        scopes: &scopes,
        can_publish: true,
    };
    cboard_storage::graph::contributions::submit_contribution(
        &p.db,
        SystemClock.now(),
        &SystemIdGen as &dyn IdGen,
        &contributor,
        &json!({
            "contributionId": format!("c-{actor}"),
            "nodes": [{
                "ref": "q",
                "type": "question",
                "title": title,
                "body": "Asked on peer A.",
                "status": "open",
                "derivation": "extracted",
                "provenance": [{ "kind": "url", "ref": "https://example.com/q" }]
            }]
        }),
    )
    .unwrap()
}

#[tokio::test]
async fn old_invites_join_the_legacy_room_only_and_re_share_adds_a_scene_room() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Shared in 0.3.0");
    // A share from before scene rooms: the legacy room alone.
    let mut old_invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    a.mgr.shutdown();
    a.db.writer()
        .execute(
            "DELETE FROM project_scene_rooms WHERE project_id = ?1",
            [&pid],
        )
        .unwrap();
    old_invite.scene_room = None;
    assert!(!old_invite.format().contains("scene_room"));

    assert_eq!(b.mgr.join(&old_invite.format()).await.unwrap(), pid);
    assert!(get_scene_room(&b.db, &pid).unwrap().is_none());
    assert!(get_project_sync(&b.db, &pid).unwrap().is_some());

    // Re-sharing keeps the legacy room and adds a scene room to the new invite.
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    assert_eq!(invite.room_id, old_invite.room_id);
    let scene_room = invite
        .scene_room
        .clone()
        .expect("scene room created on re-share");
    assert_eq!(
        get_scene_room(&a.db, &pid).unwrap().unwrap().room_id,
        scene_room.room_id
    );
    // Sharing again returns the same scene room.
    assert_eq!(
        a.mgr
            .share(&pid, &relay.url, None)
            .await
            .unwrap()
            .scene_room,
        Some(scene_room.clone())
    );

    // B joins with the new invite and the scene syncs.
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"After re-share"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    a.mgr.notify_scene_change(&pid);
    b.mgr.join(&invite.format()).await.unwrap();
    wait_until("B syncs the scene after the new invite", || async {
        titles(&b.rows(&pid).await) == ["After re-share"]
    })
    .await;
}

#[tokio::test]
async fn a_relay_that_drops_every_connection_is_retried_with_backoff() {
    use cboard_sync::scene_room::{run_scene_room_loop, SceneRoomRecord};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::sync::{mpsc, watch};

    let tmp = cboard_testdir::TempDir::new().unwrap();
    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Flaky relay");

    // Accepts the WebSocket handshake, then closes at once.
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
    let room = SceneRoomRecord {
        project_id: pid.clone(),
        relay_url,
        room_id: "room".into(),
        share_token: "tok".into(),
    };
    let task = tokio::spawn(run_scene_room_loop(
        Arc::clone(&a.scene),
        a.mgr.scene_hub(&pid),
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
    // 250 + 500 ms of backoff fit in 1.5 s: about 3 attempts. A hot loop makes hundreds.
    let n = accepted.load(Ordering::SeqCst);
    assert!((1..=6).contains(&n), "{n} connection attempts in 1.5 s");
}

#[tokio::test]
async fn a_restored_scene_room_calls_the_scene_changed_callback_for_remote_updates() {
    use cboard_sync::SyncManager;
    use std::sync::{Arc, Mutex};

    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Restored");
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();
    // B restarts: a fresh manager with the callback finds the stored scene room in start_all.
    b.mgr.shutdown();
    let hinted = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&hinted);
    let restarted = SyncManager::new(Arc::clone(&b.db), b.user.clone(), None)
        .with_scene(Arc::clone(&b.scene))
        .with_scene_changed(Arc::new(move |project: &str| {
            sink.lock().unwrap().push(project.to_owned());
        }));
    restarted.start_all();

    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Remote"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    a.mgr.notify_scene_change(&pid);
    wait_until("the callback fires for the remote update", || async {
        !hinted.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(hinted.lock().unwrap()[0], pid);
    assert_eq!(titles(&b.rows(&pid).await), ["Remote"]);
    restarted.shutdown();
}
