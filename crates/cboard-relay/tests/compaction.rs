//! A room's older updates are merged into one row, and no device loses anything by it.

use cboard_relay::{build_router, serve, RelayConfig, TAG_UPDATE, TAG_VV};
use futures_util::{SinkExt, StreamExt};
use loro::{ExportMode, LoroDoc, VersionVector};
use rusqlite::{params, Connection};
use std::path::Path;
use tokio::sync::oneshot;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    MaybeTlsStream, WebSocketStream,
};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct Relay {
    base: String,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Relay {
    async fn start(db: &Path) -> Self {
        let app = build_router(RelayConfig {
            db_path: db.to_path_buf(),
            admin_key: None,
        })
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (stop, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = serve(listener, app, async move {
                let _ = rx.await;
            })
            .await;
        });
        Self {
            base,
            stop: Some(stop),
            task,
        }
    }

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        let _ = self.task.await;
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

/// (rows, bytes) of the updates stored for a room.
fn stored(db: &Path, room: &Room) -> (i64, i64) {
    Connection::open(db)
        .unwrap()
        .query_row(
            "SELECT count(*), coalesce(sum(length(update_blob)), 0) FROM room_updates
             WHERE room_id = ?1",
            [&room.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

/// Merging runs beside the connection, so its result shows a moment later.
async fn wait_for_fewer_rows(db: &Path, room: &Room, than: i64) -> (i64, i64) {
    for _ in 0..500 {
        let now = stored(db, room);
        if now.0 < than {
            return now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!(
        "the relay still stores {} rows, expected fewer than {than}",
        stored(db, room).0
    );
}

#[tokio::test]
async fn many_small_edits_are_merged_and_an_offline_device_still_syncs() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db = tmp.path().join("relay.db");
    let relay = Relay::start(&db).await;
    let room = relay.new_room().await;

    let writer = peer(1);
    let mut ws = relay.connect(&room).await;
    let mut updates = typed(&writer, 10);
    for u in &updates {
        send(&mut ws, TAG_UPDATE, u).await;
    }
    catch_up(&mut ws, &writer).await;

    // This device leaves with the first ten letters and writes while it is offline.
    let offline = peer(2);
    let mut other = relay.connect(&room).await;
    catch_up(&mut other, &offline).await;
    assert_eq!(text(&offline).len(), 10);
    drop(other);
    let base = offline.oplog_vv();
    offline.get_text("t").insert(0, "offline ").unwrap();
    offline.commit();

    let more = typed(&writer, 2_000);
    for u in &more {
        send(&mut ws, TAG_UPDATE, u).await;
    }
    catch_up(&mut ws, &writer).await;
    updates.extend(more);
    let sent: usize = updates.iter().map(Vec::len).sum();
    let (_, bytes) = wait_for_fewer_rows(&db, &room, 1_500).await;
    assert!(
        (bytes as usize) < sent,
        "{bytes} bytes stored for {sent} sent"
    );

    let mut back = relay.connect(&room).await;
    let own = offline.export(ExportMode::updates(&base)).unwrap();
    send(&mut back, TAG_UPDATE, &own).await;
    catch_up(&mut back, &offline).await;
    catch_up(&mut ws, &writer).await;
    assert_eq!(text(&offline).len(), 10 + 2_000 + "offline ".len());
    assert_eq!(text(&offline), text(&writer));
    drop((ws, back));
    relay.stop().await;

    let relay = Relay::start(&db).await;
    let fresh = peer(3);
    let mut ws = relay.connect(&room).await;
    catch_up(&mut ws, &fresh).await;
    assert_eq!(text(&fresh), text(&writer));
}

/// An update can arrive before the one it builds on. A snapshot does not contain it yet.
#[tokio::test]
async fn an_update_that_waits_for_an_earlier_one_survives_the_merge() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db = tmp.path().join("relay.db");
    let relay = Relay::start(&db).await;
    let room = relay.new_room().await;
    let mut ws = relay.connect(&room).await;

    let early = peer(7);
    let waiting = typed(&early, 2);
    send(&mut ws, TAG_UPDATE, &waiting[1]).await;

    let writer = peer(1);
    for u in typed(&writer, 2_000) {
        send(&mut ws, TAG_UPDATE, &u).await;
    }
    catch_up(&mut ws, &writer).await;
    wait_for_fewer_rows(&db, &room, 1_500).await;
    drop(ws);
    relay.stop().await;

    let relay = Relay::start(&db).await;
    let mut ws = relay.connect(&room).await;
    send(&mut ws, TAG_UPDATE, &waiting[0]).await;
    let fresh = peer(3);
    catch_up(&mut ws, &fresh).await;
    assert_eq!(text(&fresh).len(), 2_002);
}

/// Relays that ran before updates were merged have one row per edit.
#[tokio::test]
async fn an_existing_room_is_merged_when_it_is_opened_and_stays_the_same_after() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db = tmp.path().join("relay.db");
    let relay = Relay::start(&db).await;
    let room = relay.new_room().await;
    relay.stop().await;

    let writer = peer(1);
    {
        let mut conn = Connection::open(&db).unwrap();
        let tx = conn.transaction().unwrap();
        for (i, u) in typed(&writer, 2_500).iter().enumerate() {
            tx.execute(
                "INSERT INTO room_updates(room_id, seq, peer_id, update_blob, created_at)
                 VALUES (?1, ?2, 1, ?3, '2026-01-01T00:00:00.000Z')",
                params![room.id, i as i64 + 1, u],
            )
            .unwrap();
        }
        tx.execute(
            "INSERT INTO room_updates(room_id, seq, peer_id, update_blob, created_at)
             VALUES (?1, 9000, 1, x'00FF00', '2026-01-01T00:00:00.000Z')",
            [&room.id],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    for _ in 0..2 {
        let relay = Relay::start(&db).await;
        let mut ws = relay.connect(&room).await;
        let fresh = peer(3);
        catch_up(&mut ws, &fresh).await;
        assert_eq!(text(&fresh), text(&writer));
        let (rows, _) = wait_for_fewer_rows(&db, &room, 2_500).await;
        assert_eq!(rows, 2, "the merged updates, and the row nobody can read");
        drop(ws);
        relay.stop().await;
    }

    // New updates go after everything stored so far.
    let relay = Relay::start(&db).await;
    let mut ws = relay.connect(&room).await;
    for u in typed(&writer, 3) {
        send(&mut ws, TAG_UPDATE, &u).await;
    }
    catch_up(&mut ws, &writer).await;
    assert_eq!(stored(&db, &room).0, 5);
}

#[tokio::test]
async fn a_merge_that_fails_keeps_every_update_and_the_room_works_on() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db = tmp.path().join("relay.db");
    let relay = Relay::start(&db).await;
    let room = relay.new_room().await;
    // Lets single updates in and stops the row that replaces them, after the delete.
    Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER no_merge BEFORE INSERT ON room_updates
             WHEN NEW.peer_id = 0 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();

    let writer = peer(1);
    let mut ws = relay.connect(&room).await;
    for u in typed(&writer, 2_000) {
        send(&mut ws, TAG_UPDATE, &u).await;
    }
    catch_up(&mut ws, &writer).await;
    drop(ws);
    relay.stop().await;
    assert_eq!(stored(&db, &room).0, 2_000);

    let relay = Relay::start(&db).await;
    let fresh = peer(3);
    let mut ws = relay.connect(&room).await;
    catch_up(&mut ws, &fresh).await;
    assert_eq!(text(&fresh), text(&writer));
}
