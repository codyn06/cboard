//! Rooms that nobody uses leave memory, and no device loses anything by it.

use cboard_relay::{build_router_with_idle_time, serve, RelayConfig, TAG_UPDATE, TAG_VV};
use futures_util::{SinkExt, StreamExt};
use loro::{ExportMode, LoroDoc, VersionVector};
use rusqlite::{params, Connection};
use std::{path::Path, time::Duration};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    MaybeTlsStream, WebSocketStream,
};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct Relay {
    base: String,
}

impl Relay {
    async fn start(db: &Path, idle: Duration) -> Self {
        let app = build_router_with_idle_time(
            RelayConfig {
                db_path: db.to_path_buf(),
                admin_key: None,
            },
            idle,
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(serve(listener, app, std::future::pending()));
        Self { base }
    }

    async fn new_room(&self) -> Room {
        let reply = reqwest::Client::new()
            .post(format!("{}/rooms", self.base))
            .send()
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&reply.bytes().await.unwrap()).unwrap();
        Room {
            id: v["room_id"].as_str().unwrap().to_owned(),
            token: v["share_token"].as_str().unwrap().to_owned(),
        }
    }

    async fn connect(&self, room: &Room) -> Ws {
        let url = format!(
            "{}/ws/rooms/{}",
            self.base.replace("http://", "ws://"),
            room.id
        );
        let mut req = url.into_client_request().unwrap();
        req.headers_mut().insert(
            "Authorization",
            HeaderValue::from_str(&format!("Bearer {}", room.token)).unwrap(),
        );
        connect_async(req).await.unwrap().0
    }
}

struct Room {
    id: String,
    token: String,
}

async fn send(ws: &mut Ws, tag: u8, payload: &[u8]) {
    let mut frame = vec![tag];
    frame.extend_from_slice(payload);
    ws.send(Message::Binary(frame.into())).await.unwrap();
}

/// Brings `doc` up to date with the relay, and returns once the relay handled every earlier frame.
async fn catch_up(ws: &mut Ws, doc: &LoroDoc) {
    send(ws, TAG_VV, &doc.oplog_vv().encode()).await;
    let relay_vv = loop {
        if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
            if b[0] == TAG_VV {
                break VersionVector::decode(&b[1..]).unwrap();
            }
            doc.import(&b[1..]).unwrap();
        }
    };
    while !doc.oplog_vv().includes_vv(&relay_vv) {
        if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
            assert_eq!(b[0], TAG_UPDATE);
            doc.import(&b[1..]).unwrap();
        }
    }
}

/// One update per typed letter, as an app sends them.
fn typed(doc: &LoroDoc, letters: usize) -> Vec<Vec<u8>> {
    let text = doc.get_text("t");
    (0..letters)
        .map(|i| {
            let before = doc.oplog_vv();
            let at = text.len_unicode();
            text.insert(at, ["a", "b", "c", "d"][i % 4]).unwrap();
            doc.commit();
            doc.export(ExportMode::updates(&before)).unwrap()
        })
        .collect()
}

fn peer(id: u64) -> LoroDoc {
    let doc = LoroDoc::new();
    doc.set_peer_id(id).unwrap();
    doc
}

fn text(doc: &LoroDoc) -> String {
    doc.get_text("t").to_string()
}

/// Stores an update behind the relay's back: only a room that loads again can know it.
fn store_directly(db: &Path, room: &Room, letters: &str) {
    let doc = peer(99);
    doc.get_text("t").insert(0, letters).unwrap();
    doc.commit();
    let update = doc.export(ExportMode::all_updates()).unwrap();
    let conn = Connection::open(db).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.execute(
        "INSERT INTO room_updates(room_id, seq, peer_id, update_blob, created_at)
         VALUES (?1, 1000, 1, ?2, '2026-01-01T00:00:00.000Z')",
        params![room.id, update],
    )
    .unwrap();
}

async fn what_a_fresh_client_sees(relay: &Relay, room: &Room) -> String {
    let mut ws = relay.connect(room).await;
    let fresh = peer(3);
    catch_up(&mut ws, &fresh).await;
    text(&fresh)
}

#[tokio::test]
async fn an_unused_room_leaves_memory_and_loads_again() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db = tmp.path().join("relay.db");
    let relay = Relay::start(&db, Duration::from_millis(50)).await;
    let room = relay.new_room().await;
    let mut ws = relay.connect(&room).await;
    let writer = peer(1);
    for u in typed(&writer, 4) {
        send(&mut ws, TAG_UPDATE, &u).await;
    }
    catch_up(&mut ws, &writer).await;
    store_directly(&db, &room, "XY");

    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        what_a_fresh_client_sees(&relay, &room).await,
        "abcd",
        "a room with a connected client stays in memory"
    );

    drop(ws);
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let seen = what_a_fresh_client_sees(&relay, &room).await;
        if seen.contains("XY") {
            assert!(seen.contains("abcd"));
            return;
        }
    }
    panic!("the room never left memory");
}

/// A room with two documents in memory would give the same number to two updates and lose one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clients_that_come_and_go_lose_nothing_while_rooms_are_freed() {
    const CLIENTS: u64 = 5;
    const VISITS: u64 = 10;
    let tmp = cboard_testdir::tempdir().unwrap();
    let relay = Relay::start(&tmp.path().join("relay.db"), Duration::ZERO).await;
    let room = relay.new_room().await;
    let visits = (1..=CLIENTS).map(|id| {
        let (relay, room) = (&relay, &room);
        async move {
            let doc = peer(id);
            for visit in 0..VISITS {
                let mut ws = relay.connect(room).await;
                for u in typed(&doc, 2) {
                    send(&mut ws, TAG_UPDATE, &u).await;
                }
                catch_up(&mut ws, &doc).await;
                drop(ws);
                // Uneven pauses, so that the room is sometimes shared and sometimes empty.
                tokio::time::sleep(Duration::from_millis((id * 7 + visit * 5) % 23)).await;
            }
        }
    });
    futures_util::future::join_all(visits).await;
    let seen = what_a_fresh_client_sees(&relay, &room).await;
    assert_eq!(seen.len() as u64, CLIENTS * VISITS * 2);
}
