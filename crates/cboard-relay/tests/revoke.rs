//! Contract tests for `DELETE /rooms/{room_id}` on `cboard-relay`:
//! - Bearer room token auth (401 on missing, wrong, or admin key; 404 on unknown room).
//! - Deletes SQLite `rooms` row and cascades `room_updates` and `room_blobs`.
//! - Works for cold rooms (no active WS) and leaves other rooms untouched.
//! - Immediately disconnects connected WebSocket peers and rejects subsequent reconnects (404).
//! - Rejects/closes concurrent or late WS upgrades racing `DELETE /rooms/{room_id}`.

use cboard_relay::{build_router, serve, RelayConfig, TAG_UPDATE, TAG_VV};
use futures_util::{SinkExt, StreamExt};
use loro::{ExportMode, LoroDoc, VersionVector};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};
use tokio::sync::oneshot;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

async fn start_relay(db_path: PathBuf, admin_key: Option<String>) -> (String, oneshot::Sender<()>) {
    let app = build_router(RelayConfig { db_path, admin_key }).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, app, async move {
            let _ = rx.await;
        })
        .await;
    });
    (format!("http://{addr}"), tx)
}

async fn create_room(http: &reqwest::Client, base: &str, admin_key: &str) -> (String, String) {
    let created: serde_json::Value = http
        .post(format!("{base}/rooms"))
        .header("Authorization", format!("Bearer {admin_key}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    (
        created["room_id"].as_str().unwrap().to_owned(),
        created["share_token"].as_str().unwrap().to_owned(),
    )
}

fn ws_request(
    base: &str,
    room_id: &str,
    token: &str,
) -> tokio_tungstenite::tungstenite::http::Request<()> {
    let ws_url = format!("{}/ws/rooms/{room_id}", base.replace("http://", "ws://"));
    let mut req = ws_url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    req
}

fn table_count(db_path: &PathBuf, table: &str, room_id: &str) -> i64 {
    rusqlite::Connection::open(db_path)
        .unwrap()
        .query_row(
            &format!("SELECT count(*) FROM {table} WHERE room_id = ?1"),
            [room_id],
            |r| r.get(0),
        )
        .unwrap()
}

async fn assert_ws_closes_promptly(
    mut ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    label: &str,
) {
    let closed = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match ws.next().await {
                None | Some(Ok(Message::Close(_))) | Some(Err(_)) => return true,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await;
    assert!(
        matches!(closed, Ok(true)),
        "{label}: WebSocket stayed open after DELETE /rooms/{{room_id}}"
    );
}

#[tokio::test]
async fn delete_room_enforces_auth_cascades_sqlite_and_disconnects_peers() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db_path = tmp.path().join("relay.db");
    let (base, stop) = start_relay(db_path.clone(), Some("admin-secret".into())).await;
    let http = reqwest::Client::new();

    let (room_a, token_a) = create_room(&http, &base, "admin-secret").await;
    let (room_b, token_b) = create_room(&http, &base, "admin-secret").await;

    // 1. Auth & 404 boundaries
    assert_eq!(
        http.delete(format!("{base}/rooms/{room_a}"))
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "missing Authorization header must be 401"
    );
    assert_eq!(
        http.delete(format!("{base}/rooms/{room_a}"))
            .header("Authorization", "Bearer wrong-token")
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "wrong bearer token must be 401"
    );
    assert_eq!(
        http.delete(format!("{base}/rooms/{room_a}"))
            .header("Authorization", "Bearer admin-secret")
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "admin key is not a room token"
    );
    assert_eq!(
        http.delete(format!("{base}/rooms/{room_a}"))
            .header("Authorization", format!("Bearer {token_b}"))
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "another room's token must be 401"
    );
    assert_eq!(
        http.delete(format!("{base}/rooms/does-not-exist"))
            .header("Authorization", format!("Bearer {token_a}"))
            .send()
            .await
            .unwrap()
            .status(),
        404,
        "unknown room must be 404"
    );

    // 2. Seed room_blobs and room_updates for room A, and keep 2 peers connected to A + 1 to B
    let blob = vec![0x11u8; 64];
    let sha = format!("{:x}", Sha256::digest(&blob));
    assert_eq!(
        http.put(format!("{base}/rooms/{room_a}/blobs/{sha}"))
            .header("Authorization", format!("Bearer {token_a}"))
            .header("Content-Type", "image/png")
            .body(blob.clone())
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    let (mut ws_a1, _) = connect_async(ws_request(&base, &room_a, &token_a))
        .await
        .unwrap();
    let (ws_a2, _) = connect_async(ws_request(&base, &room_a, &token_a))
        .await
        .unwrap();
    let (mut ws_b, _) = connect_async(ws_request(&base, &room_b, &token_b))
        .await
        .unwrap();

    let doc = LoroDoc::new();
    doc.get_map("m").insert("k", "v").unwrap();
    doc.commit();
    let mut upd = vec![TAG_UPDATE];
    upd.extend_from_slice(&doc.export(ExportMode::Snapshot).unwrap());
    ws_a1.send(Message::Binary(upd.into())).await.unwrap();
    let mut vv = vec![TAG_VV];
    vv.extend_from_slice(&VersionVector::new().encode());
    ws_a1.send(Message::Binary(vv.into())).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(30), ws_a1.next())
        .await
        .unwrap();

    assert_eq!(table_count(&db_path, "rooms", &room_a), 1);
    assert_eq!(table_count(&db_path, "room_updates", &room_a), 1);
    assert_eq!(table_count(&db_path, "room_blobs", &room_a), 1);

    // 3. Delete room A with its valid bearer token -> 200 {"ok": true}
    let res = http
        .delete(format!("{base}/rooms/{room_a}"))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = res.json().await.unwrap();
    assert_eq!(body["ok"], true);

    // 4. SQLite cascade delete
    assert_eq!(table_count(&db_path, "rooms", &room_a), 0);
    assert_eq!(table_count(&db_path, "room_updates", &room_a), 0);
    assert_eq!(table_count(&db_path, "room_blobs", &room_a), 0);

    // 5. Connected peers on room A close promptly
    assert_ws_closes_promptly(ws_a1, "peer A1").await;
    assert_ws_closes_promptly(ws_a2, "peer A2").await;

    // 6. Repeat DELETE, blob GET, and WS reconnect all return 404
    assert_eq!(
        http.delete(format!("{base}/rooms/{room_a}"))
            .header("Authorization", format!("Bearer {token_a}"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        http.get(format!("{base}/rooms/{room_a}/blobs/{sha}"))
            .header("Authorization", format!("Bearer {token_a}"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    match connect_async(ws_request(&base, &room_a, &token_a)).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            assert_eq!(resp.status().as_u16(), 404);
        }
        other => panic!("expected HTTP 404 on reconnect to deleted room, got {other:?}"),
    }

    // 7. Room B remains intact and its WS stays usable
    assert_eq!(table_count(&db_path, "rooms", &room_b), 1);
    let mut vv_b = vec![TAG_VV];
    vv_b.extend_from_slice(&VersionVector::new().encode());
    ws_b.send(Message::Binary(vv_b.into())).await.unwrap();
    let msg_b = tokio::time::timeout(Duration::from_secs(30), ws_b.next())
        .await
        .expect("room B WS must stay alive")
        .expect("room B WS must not EOF")
        .expect("room B WS frame ok");
    assert!(matches!(msg_b, Message::Binary(_)));
    let _ = ws_b.close(None).await;

    // 8. Cold room (never opened over WS) deletes cleanly too
    let (room_cold, token_cold) = create_room(&http, &base, "admin-secret").await;
    assert_eq!(
        http.delete(format!("{base}/rooms/{room_cold}"))
            .header("Authorization", format!("Bearer {token_cold}"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(table_count(&db_path, "rooms", &room_cold), 0);

    let _ = stop.send(());
}

#[tokio::test]
async fn delete_room_race_never_leaves_late_ws_peer_open() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db_path = tmp.path().join("relay-race.db");
    let (base, stop) = start_relay(db_path.clone(), None).await;
    let http = reqwest::Client::new();

    for iter in 0..16 {
        let created: serde_json::Value = http
            .post(format!("{base}/rooms"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let room_id = created["room_id"].as_str().unwrap().to_owned();
        let token = created["share_token"].as_str().unwrap().to_owned();

        // Warm RoomState on half the iterations to exercise both cached-room and cold-room races.
        let warm_ws = if iter % 2 == 0 {
            Some(
                connect_async(ws_request(&base, &room_id, &token))
                    .await
                    .unwrap()
                    .0,
            )
        } else {
            None
        };

        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(5));
        let mut ws_tasks = Vec::new();
        for _ in 0..4 {
            let b = base.clone();
            let r = room_id.clone();
            let t = token.clone();
            let bar = std::sync::Arc::clone(&barrier);
            ws_tasks.push(tokio::spawn(async move {
                bar.wait().await;
                connect_async(ws_request(&b, &r, &t)).await
            }));
        }

        let del_http = http.clone();
        let del_base = base.clone();
        let del_room = room_id.clone();
        let del_tok = token.clone();
        let del_bar = std::sync::Arc::clone(&barrier);
        let del_task = tokio::spawn(async move {
            del_bar.wait().await;
            del_http
                .delete(format!("{del_base}/rooms/{del_room}"))
                .header("Authorization", format!("Bearer {del_tok}"))
                .send()
                .await
                .unwrap()
                .status()
        });

        let del_status = del_task.await.unwrap();
        assert_eq!(del_status, 200, "iter {iter}: DELETE must succeed");

        if let Some(ws) = warm_ws {
            assert_ws_closes_promptly(ws, &format!("iter {iter} warm peer")).await;
        }
        for (i, t) in ws_tasks.into_iter().enumerate() {
            match t.await.unwrap() {
                Ok((ws, _)) => {
                    assert_ws_closes_promptly(ws, &format!("iter {iter} racing peer {i}")).await;
                }
                Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
                    assert_eq!(resp.status().as_u16(), 404);
                }
                Err(e) => panic!("iter {iter} racing peer {i}: unexpected WS error {e}"),
            }
        }
        assert_eq!(table_count(&db_path, "rooms", &room_id), 0);
        assert_eq!(table_count(&db_path, "room_updates", &room_id), 0);
        assert_eq!(table_count(&db_path, "room_blobs", &room_id), 0);
    }

    let _ = stop.send(());
}
