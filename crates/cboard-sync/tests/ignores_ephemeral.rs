//! An existing sync client keeps syncing when a peer injects ephemeral / asset-notify frames
//! (valid, empty and malformed) through a real in-process relay.

mod common;

use cboard_core::{
    board::wire_element,
    seams::{Clock, IdGen, SystemClock, SystemIdGen},
};
use cboard_relay::{build_router, serve, RelayConfig};
use cboard_storage::{boards, migrate::migrate, projects, users, Db};
use cboard_sync::{
    client::{ws_room_url, TAG_ASSET_NOTIFY, TAG_EPHEMERAL},
    join_project, share_project, InviteUri, SyncManager,
};
use common::wait_until;
use futures_util::SinkExt;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::oneshot;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

fn init_peer_db(path: &std::path::Path) -> (Arc<Db>, String) {
    let db = Arc::new(Db::open(path).unwrap());
    migrate(&db).unwrap();
    let user_id = SystemIdGen.new_id().to_string();
    db.write(|conn| users::create(conn, SystemClock.now(), &user_id, None, Some("You")))
        .unwrap();
    (db, user_id)
}

fn has_element(db: &Db, board_id: &str, element_id: &str) -> bool {
    let conn = db.writer();
    conn.query_row(
        "SELECT count(*) FROM whiteboard_elements WHERE board_id = ?1 AND element_id = ?2",
        [board_id, element_id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        > 0
}

#[tokio::test]
async fn room_loops_ignore_ephemeral_and_asset_notify_frames() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let app = build_router(RelayConfig {
        db_path: tmp.path().join("relay.db"),
        admin_key: None,
    })
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("http://{}", listener.local_addr().unwrap());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, app, async move {
            let _ = stop_rx.await;
        })
        .await;
    });

    let (db_a, user_a) = init_peer_db(&tmp.path().join("a.db"));
    let (db_b, user_b) = init_peer_db(&tmp.path().join("b.db"));
    let proj = projects::create(
        &db_a,
        &SystemIdGen,
        SystemClock.now(),
        &user_a,
        "Ephemeral",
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

    let invite = share_project(&db_a, &project_id, &relay_url, None)
        .await
        .unwrap();
    join_project(&db_b, &invite.format(), &user_b)
        .await
        .unwrap();
    let mgr_a = SyncManager::new(Arc::clone(&db_a), user_a.clone(), None);
    let mgr_b = SyncManager::new(Arc::clone(&db_b), user_b.clone(), None);
    mgr_a.start_all();
    mgr_b.start_all();
    // An element received from the other peer proves that peer's room loop is connected.
    for (from_db, from_mgr, from_user, to_db, id) in [
        (&db_a, &mgr_a, &user_a, &db_b, "el-ready-a"),
        (&db_b, &mgr_b, &user_b, &db_a, "el-ready-b"),
    ] {
        let el = wire_element(&json!({
            "id": id,
            "type": "rectangle",
            "version": 1,
            "versionNonce": 1,
            "index": "Zz",
            "isDeleted": false
        }))
        .unwrap();
        from_db
            .write(|conn| {
                boards::apply_ops(conn, SystemClock.now(), &board_id, from_user, id, &[el])
            })
            .unwrap();
        from_mgr.notify_local_change(&project_id);
        wait_until("both room loops connect", || async {
            has_element(to_db, &board_id, id)
        })
        .await;
    }

    // Rogue peer in the same room spams presence frames, including garbage.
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
    for payload in [
        vec![TAG_EPHEMERAL],
        vec![TAG_EPHEMERAL, 1, 3, 0xff, 0xff],
        vec![TAG_EPHEMERAL, 0x02, 0x02, 0x02], // looks like a TAG_UPDATE payload
        vec![TAG_ASSET_NOTIFY],
        vec![TAG_ASSET_NOTIFY, 1, 2, 3],
    ] {
        rogue.send(Message::Binary(payload.into())).await.unwrap();
    }

    // Live edit on A must still reach B (B's loop was not disconnected / poisoned).
    let el = wire_element(&json!({
        "id": "el-after-ephemeral",
        "type": "rectangle",
        "version": 1,
        "versionNonce": 5,
        "index": "a0",
        "isDeleted": false
    }))
    .unwrap();
    db_a.write(|conn| {
        boards::apply_ops(conn, SystemClock.now(), &board_id, &user_a, "op-1", &[el])
    })
    .unwrap();
    mgr_a.notify_local_change(&project_id);
    wait_until("peer B stopped syncing after ephemeral frames", || async {
        has_element(&db_b, &board_id, "el-after-ephemeral")
    })
    .await;

    // And the reverse direction after more presence traffic.
    rogue
        .send(Message::Binary(vec![TAG_EPHEMERAL, 9, 9, 9].into()))
        .await
        .unwrap();
    let el = wire_element(&json!({
        "id": "el-from-b",
        "type": "ellipse",
        "version": 1,
        "versionNonce": 6,
        "index": "a1",
        "isDeleted": false
    }))
    .unwrap();
    db_b.write(|conn| {
        boards::apply_ops(conn, SystemClock.now(), &board_id, &user_b, "op-2", &[el])
    })
    .unwrap();
    mgr_b.notify_local_change(&project_id);
    wait_until("peer A stopped syncing after ephemeral frames", || async {
        has_element(&db_a, &board_id, "el-from-b")
    })
    .await;
    mgr_a.shutdown();
    mgr_b.shutdown();
    let _ = stop_tx.send(());
}
