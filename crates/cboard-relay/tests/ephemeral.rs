//! Ephemeral / asset-notify framing, blob size limits and quota tests for `cboard-relay`.

use cboard_core::presence::{AssetNotify, Ephemeral, ViewState};
use cboard_relay::{
    build_router, build_router_with_quota, serve, RelayConfig, MAX_BLOB_BYTES, MAX_EPHEMERAL_BYTES,
    MAX_WS_FRAME_BYTES, ROOM_BLOB_QUOTA_BYTES, TAG_ASSET_NOTIFY, TAG_EPHEMERAL, TAG_UPDATE, TAG_VV,
};
use futures_util::{SinkExt, StreamExt};
use loro::VersionVector;
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};
use tokio::{net::TcpStream, sync::oneshot};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    MaybeTlsStream, WebSocketStream,
};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn start(db_path: PathBuf, quota: Option<i64>) -> (String, oneshot::Sender<()>) {
    let cfg = RelayConfig {
        db_path,
        admin_key: None,
    };
    let app = match quota {
        Some(q) => build_router_with_quota(cfg, q),
        None => build_router(cfg),
    }
    .unwrap();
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

async fn new_room(base: &str) -> (String, String) {
    let v: serde_json::Value = reqwest::Client::new()
        .post(format!("{base}/rooms"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    (
        v["room_id"].as_str().unwrap().to_owned(),
        v["share_token"].as_str().unwrap().to_owned(),
    )
}

async fn connect(base: &str, room: &str, token: &str) -> Ws {
    let url = format!("{}/ws/rooms/{room}", base.replace("http://", "ws://"));
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    connect_async(req).await.unwrap().0
}

fn frame(tag: u8, payload: &[u8]) -> Message {
    let mut v = vec![tag];
    v.extend_from_slice(payload);
    Message::Binary(v.into())
}

/// Next binary frame within `ms`, or None on timeout.
async fn recv(ws: &mut Ws, ms: u64) -> Option<Vec<u8>> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, ws.next()).await {
            Ok(Some(Ok(Message::Binary(b)))) => return Some(b.to_vec()),
            Ok(Some(Ok(_))) => {}
            _ => return None,
        }
    }
}

/// Proves the connection is alive and that nothing else is queued ahead of the VV reply.
async fn assert_alive_and_idle(ws: &mut Ws) {
    ws.send(frame(TAG_VV, &VersionVector::new().encode()))
        .await
        .unwrap();
    let reply = recv(ws, 30_000)
        .await
        .expect("relay must answer a VV frame");
    assert_eq!(reply[0], TAG_VV, "unexpected frame queued before VV reply");
    // The relay follows its VV with the (possibly empty-doc) catch-up update.
    if let Some(f) = recv(ws, 100).await {
        assert_eq!(f[0], TAG_UPDATE, "unexpected frame after VV reply");
    }
}

fn sha_hex(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}

async fn put_blob(base: &str, room: &str, token: &str, data: Vec<u8>) -> reqwest::StatusCode {
    let sha = sha_hex(&data);
    reqwest::Client::new()
        .put(format!("{base}/rooms/{room}/blobs/{sha}"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "image/png")
        .body(data)
        .send()
        .await
        .unwrap()
        .status()
}

#[test]
fn ephemeral_cap_is_below_ws_frame_cap_and_blob_limits_raised() {
    const { assert!(MAX_EPHEMERAL_BYTES <= MAX_WS_FRAME_BYTES) };
    assert_eq!(MAX_EPHEMERAL_BYTES, 64 * 1024);
    assert_eq!(MAX_WS_FRAME_BYTES, 8 * 1024 * 1024);
    assert_eq!(MAX_BLOB_BYTES, 50 * 1024 * 1024);
    assert_eq!(ROOM_BLOB_QUOTA_BYTES, 500 * 1024 * 1024);
}

#[tokio::test]
async fn ephemeral_fans_out_to_others_only_and_is_never_persisted() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db = tmp.path().join("relay.db");
    let (base, stop) = start(db.clone(), None).await;
    let (room, token) = new_room(&base).await;
    let mut a = connect(&base, &room, &token).await;
    let mut b = connect(&base, &room, &token).await;
    let mut c = connect(&base, &room, &token).await;
    // Make sure all three are registered before sending.
    assert_alive_and_idle(&mut a).await;
    assert_alive_and_idle(&mut b).await;
    assert_alive_and_idle(&mut c).await;

    a.send(frame(TAG_EPHEMERAL, b"hello-cursor")).await.unwrap();
    for ws in [&mut b, &mut c] {
        let got = recv(ws, 30_000).await.expect("peer must receive ephemeral");
        assert_eq!(got, [&[TAG_EPHEMERAL][..], b"hello-cursor"].concat());
    }
    // No echo: A's next frame is its own VV reply.
    assert_alive_and_idle(&mut a).await;
    assert!(recv(&mut b, 150).await.is_none());

    let _ = stop.send(());
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Nothing persisted: store has no updates and a reloaded room replays nothing.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let n: i64 = conn
        .query_row("SELECT count(*) FROM room_updates", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    drop(conn);
    let (base2, stop2) = start(db, None).await;
    let mut late = connect(&base2, &room, &token).await;
    assert_alive_and_idle(&mut late).await;
    assert!(recv(&mut late, 150).await.is_none());
    let _ = stop2.send(());
}

#[tokio::test]
async fn oversized_ephemeral_dropped_exact_limit_passes_malformed_survives() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let (base, stop) = start(tmp.path().join("relay.db"), None).await;
    let (room, token) = new_room(&base).await;
    let mut a = connect(&base, &room, &token).await;
    let mut b = connect(&base, &room, &token).await;
    assert_alive_and_idle(&mut a).await;
    assert_alive_and_idle(&mut b).await;

    a.send(frame(TAG_EPHEMERAL, &vec![7u8; MAX_EPHEMERAL_BYTES + 1]))
        .await
        .unwrap();
    assert_alive_and_idle(&mut a).await; // connection stays open
    assert!(
        recv(&mut b, 200).await.is_none(),
        "oversized must be dropped"
    );

    a.send(frame(TAG_EPHEMERAL, &vec![7u8; MAX_EPHEMERAL_BYTES]))
        .await
        .unwrap();
    let got = recv(&mut b, 30_000)
        .await
        .expect("64 KiB payload must pass");
    assert_eq!(got.len(), 1 + MAX_EPHEMERAL_BYTES);

    // Empty / malformed ephemeral and asset-notify frames, plus an unknown tag.
    for m in [
        vec![TAG_EPHEMERAL],
        vec![TAG_ASSET_NOTIFY],
        vec![TAG_ASSET_NOTIFY, 1, 2, 3],
        vec![TAG_ASSET_NOTIFY, 9, 0, 0],
        vec![0x7f, 1, 2],
    ] {
        a.send(Message::Binary(m.into())).await.unwrap();
    }
    assert_alive_and_idle(&mut a).await;
    assert!(recv(&mut b, 200).await.is_none());
    // Room still works for the other peer too.
    a.send(frame(TAG_EPHEMERAL, b"after")).await.unwrap();
    assert!(recv(&mut b, 30_000).await.is_some());
    let _ = stop.send(());
}

#[tokio::test]
async fn asset_notify_relayed_only_for_existing_blob() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let (base, stop) = start(tmp.path().join("relay.db"), None).await;
    let (room, token) = new_room(&base).await;
    let mut a = connect(&base, &room, &token).await;
    let mut b = connect(&base, &room, &token).await;
    assert_alive_and_idle(&mut a).await;
    assert_alive_and_idle(&mut b).await;

    let data = vec![0x5au8; 1000];
    let digest: [u8; 32] = Sha256::digest(&data).into();
    let notify = AssetNotify {
        asset_hash: digest,
        size: data.len() as u64,
        mime: "image/png".into(),
    }
    .encode()
    .unwrap();

    // Blob not uploaded yet: dropped.
    a.send(frame(TAG_ASSET_NOTIFY, &notify)).await.unwrap();
    assert_alive_and_idle(&mut a).await;
    assert!(recv(&mut b, 200).await.is_none());

    // Unknown blob: GET is 404.
    let http = reqwest::Client::new();
    let url = format!("{base}/rooms/{room}/blobs/{}", sha_hex(&data));
    let res = http
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);

    assert_eq!(put_blob(&base, &room, &token, data).await, 200);
    a.send(frame(TAG_ASSET_NOTIFY, &notify)).await.unwrap();
    let got = recv(&mut b, 30_000)
        .await
        .expect("notify after upload relays");
    assert_eq!(got, [&[TAG_ASSET_NOTIFY][..], &notify].concat());
    assert_alive_and_idle(&mut a).await; // not echoed

    // A blob in another room does not satisfy the check.
    let (room2, token2) = new_room(&base).await;
    let mut c = connect(&base, &room2, &token2).await;
    let mut d = connect(&base, &room2, &token2).await;
    assert_alive_and_idle(&mut c).await;
    assert_alive_and_idle(&mut d).await;
    c.send(frame(TAG_ASSET_NOTIFY, &notify)).await.unwrap();
    assert_alive_and_idle(&mut c).await;
    assert!(recv(&mut d, 200).await.is_none());
    let _ = stop.send(());
}

#[tokio::test]
async fn blob_limit_is_exactly_50_mib() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let (base, stop) = start(tmp.path().join("relay.db"), None).await;
    let (room, token) = new_room(&base).await;
    let ok = vec![0x11u8; MAX_BLOB_BYTES];
    assert_eq!(put_blob(&base, &room, &token, ok).await, 200);
    let too_big = vec![0x22u8; MAX_BLOB_BYTES + 1];
    assert_eq!(put_blob(&base, &room, &token, too_big).await, 413);
    let _ = stop.send(());
}

#[tokio::test]
async fn room_quota_overflow_is_rejected_with_413() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let (base, stop) = start(tmp.path().join("relay.db"), Some(1000)).await;
    let (room, token) = new_room(&base).await;
    assert_eq!(put_blob(&base, &room, &token, vec![1u8; 600]).await, 200);
    assert_eq!(put_blob(&base, &room, &token, vec![2u8; 600]).await, 413);
    // Re-uploading an existing blob does not count against the quota again.
    assert_eq!(put_blob(&base, &room, &token, vec![1u8; 600]).await, 200);
    // Still fits.
    assert_eq!(put_blob(&base, &room, &token, vec![3u8; 400]).await, 200);
    assert_eq!(put_blob(&base, &room, &token, vec![4u8; 1]).await, 413);
    let _ = stop.send(());
}

/// The relay never reads ephemeral payloads, so a kind added later passes through it unchanged.
#[tokio::test]
async fn a_view_frame_is_forwarded_byte_for_byte() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let (base, stop) = start(tmp.path().join("relay.db"), None).await;
    let (room, token) = new_room(&base).await;
    let mut a = connect(&base, &room, &token).await;
    let mut b = connect(&base, &room, &token).await;
    assert_alive_and_idle(&mut a).await;
    assert_alive_and_idle(&mut b).await;

    let view = Ephemeral::View(ViewState {
        peer: 5,
        page_id: "page-1".into(),
        x: 1.0,
        y: 2.0,
        zoom: 0.5,
        following: 0,
    })
    .encode()
    .unwrap();
    a.send(frame(TAG_EPHEMERAL, &view)).await.unwrap();
    let got = recv(&mut b, 30_000).await.expect("view must be relayed");
    assert_eq!(got, [&[TAG_EPHEMERAL][..], &view].concat());
    let _ = stop.send(());
}
