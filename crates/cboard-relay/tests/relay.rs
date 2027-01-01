//! Integration tests for `cboard-relay`: admin key auth, room token auth, 3 MiB blob upload
//! (validating DefaultBodyLimit > 2 MiB), digest verification, and SQLite restart recovery.

use cboard_relay::{
    build_router, build_router_with_limits, serve, RelayConfig, ROOM_BLOB_QUOTA_BYTES, TAG_UPDATE,
    TAG_VV,
};
use futures_util::{SinkExt, StreamExt};
use loro::{ExportMode, LoroDoc, VersionVector};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

async fn start_relay(
    db_path: std::path::PathBuf,
    admin_key: Option<String>,
) -> (String, oneshot::Sender<()>) {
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

#[tokio::test]
async fn relay_auth_large_blobs_and_restart_recovery() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db_path = tmp.path().join("relay.db");
    let (base, stop1) = start_relay(db_path.clone(), Some("secret-admin".into())).await;
    let http = reqwest::Client::new();

    // 1. /healthz
    assert_eq!(
        http.get(format!("{base}/healthz"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // 2. POST /rooms enforces admin_key
    assert_eq!(
        http.post(format!("{base}/rooms"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let created: serde_json::Value = http
        .post(format!("{base}/rooms"))
        .header("Authorization", "Bearer secret-admin")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let room_id = created["room_id"].as_str().unwrap().to_owned();
    let token = created["share_token"].as_str().unwrap().to_owned();

    // 3. Blob auth (401 bad token, 404 unknown room), digest check (400), and 3 MiB blob upload (200)
    let blob_3mb = vec![0x42u8; 3 * 1024 * 1024];
    let sha = format!("{:x}", Sha256::digest(&blob_3mb));

    assert_eq!(
        http.put(format!("{base}/rooms/{room_id}/blobs/{sha}"))
            .header("Authorization", "Bearer wrong")
            .body(blob_3mb.clone())
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.put(format!("{base}/rooms/nonexistent/blobs/{sha}"))
            .header("Authorization", format!("Bearer {token}"))
            .body(blob_3mb.clone())
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        http.put(format!("{base}/rooms/{room_id}/blobs/{sha}"))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "image/png")
            .body(vec![1u8, 2, 3])
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        http.put(format!("{base}/rooms/{room_id}/blobs/{sha}"))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "image/png")
            .body(blob_3mb.clone())
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    for (hash, token, expected) in [
        (&sha, token.as_str(), 200),
        (&"0".repeat(64), token.as_str(), 404),
        (&sha, "wrong", 401),
    ] {
        let asked = http
            .head(format!("{base}/rooms/{room_id}/blobs/{hash}"))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(asked.status(), expected);
        // The file itself is not read to answer.
        assert_ne!(
            asked.headers().get("content-type").map(|v| v.as_bytes()),
            Some(&b"image/png"[..])
        );
    }
    let downloaded = http
        .get(format!("{base}/rooms/{room_id}/blobs/{sha}"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(downloaded.len(), blob_3mb.len());

    // 4. Push Loro update over WS, shut down relay, restart against same SQLite DB, verify recovery
    let doc = LoroDoc::new();
    doc.get_map("project").insert("title", "Persisted").unwrap();
    doc.commit();
    let snap = doc.export(ExportMode::Snapshot).unwrap();

    let ws_url = format!("{}/ws/rooms/{room_id}", base.replace("http://", "ws://"));
    let mut req = ws_url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    let (mut ws, _) = connect_async(req).await.unwrap();
    let mut frame = vec![TAG_UPDATE];
    frame.extend_from_slice(&snap);
    ws.send(Message::Binary(frame.into())).await.unwrap();
    let mut vv = vec![TAG_VV];
    vv.extend_from_slice(&VersionVector::new().encode());
    ws.send(Message::Binary(vv.into())).await.unwrap();
    let _ = ws.next().await;
    let _ = ws.close(None).await;

    let _ = stop1.send(());
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let (base2, stop2) = start_relay(db_path, None).await;
    let ws_url2 = format!("{}/ws/rooms/{room_id}", base2.replace("http://", "ws://"));
    let mut req2 = ws_url2.into_client_request().unwrap();
    req2.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    let (mut ws2, _) = connect_async(req2).await.unwrap();
    let mut vv2 = vec![TAG_VV];
    vv2.extend_from_slice(&VersionVector::new().encode());
    ws2.send(Message::Binary(vv2.into())).await.unwrap();

    let mut recovered = Vec::new();
    for _ in 0..2 {
        if let Some(Ok(Message::Binary(b))) = ws2.next().await {
            if b.first() == Some(&TAG_UPDATE) {
                recovered = b[1..].to_vec();
            }
        }
    }
    let doc2 = LoroDoc::new();
    doc2.import(&recovered).unwrap();
    assert_eq!(
        doc2.get_map("project").get("title").and_then(|v| match v {
            loro::ValueOrContainer::Value(loro::LoroValue::String(s)) => Some(s.to_string()),
            _ => None,
        }),
        Some("Persisted".to_owned())
    );
    let _ = stop2.send(());
}

#[tokio::test]
async fn relay_chunks_catchup_updates_below_ws_frame_limit() {
    let tmp = cboard_testdir::tempdir().unwrap();
    let db_path = tmp.path().join("relay-chunk.db");
    let frame_cap = 16 * 1024;
    let app = build_router_with_limits(
        RelayConfig {
            db_path,
            admin_key: None,
        },
        ROOM_BLOB_QUOTA_BYTES,
        frame_cap,
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, app, async move {
            let _ = stop_rx.await;
        })
        .await;
    });

    let http = reqwest::Client::new();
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

    // Push ~40 KiB of incompressible updates across 10 small commits so each upload is well under
    // the 16 KiB frame cap, while the combined room state exceeds it.
    let ws_url = format!("{}/ws/rooms/{room_id}", base.replace("http://", "ws://"));
    let mut req = ws_url.clone().into_client_request().unwrap();
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    let (mut ws_a, _) = connect_async(req).await.unwrap();

    let doc_a = LoroDoc::new();
    doc_a.set_peer_id(101).unwrap();
    let mut state = 0x1234_5678_9abc_def0u64;
    for batch in 0..10u32 {
        let prev_vv = doc_a.oplog_vv();
        for i in 0..4u32 {
            let mut s = String::with_capacity(1024);
            for _ in 0..1024 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                s.push((b'a' + (state % 26) as u8) as char);
            }
            doc_a
                .get_map("entries")
                .insert(&format!("k-{batch}-{i}"), s)
                .unwrap();
        }
        doc_a.commit();
        let delta = doc_a.export(ExportMode::updates(&prev_vv)).unwrap();
        assert!(delta.len() < frame_cap);
        let mut frame = vec![TAG_UPDATE];
        frame.extend_from_slice(&delta);
        ws_a.send(Message::Binary(frame.into())).await.unwrap();
    }
    let full = doc_a
        .export(ExportMode::updates(&VersionVector::new()))
        .unwrap();
    assert!(full.len() > frame_cap, "combined doc len={}", full.len());

    // Confirm relay processed all uploads before closing peer A.
    let mut vv_req = vec![TAG_VV];
    vv_req.extend_from_slice(&VersionVector::new().encode());
    ws_a.send(Message::Binary(vv_req.into())).await.unwrap();
    while let Some(Ok(Message::Binary(b))) = ws_a.next().await {
        if b.first() == Some(&TAG_VV) {
            let rvv = VersionVector::decode(&b[1..]).unwrap();
            if rvv.includes_vv(&doc_a.oplog_vv()) {
                break;
            }
        }
    }
    let _ = ws_a.close(None).await;

    // Peer B connects with an empty VV: relay MUST split catch-up into multiple frames <= frame_cap.
    let mut req_b = ws_url.into_client_request().unwrap();
    req_b.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    let (mut ws_b, _) = connect_async(req_b).await.unwrap();
    let mut empty_vv = vec![TAG_VV];
    empty_vv.extend_from_slice(&VersionVector::new().encode());
    ws_b.send(Message::Binary(empty_vv.into())).await.unwrap();

    let doc_b = LoroDoc::new();
    let mut target_vv: Option<VersionVector> = None;
    let mut update_frames = 0usize;
    while let Some(Ok(Message::Binary(b))) = ws_b.next().await {
        assert!(
            b.len() <= frame_cap,
            "relay sent oversized frame {} > {frame_cap}",
            b.len()
        );
        match b.first().copied() {
            Some(TAG_VV) => {
                target_vv = Some(VersionVector::decode(&b[1..]).unwrap());
            }
            Some(TAG_UPDATE) => {
                update_frames += 1;
                let st = doc_b.import(&b[1..]).unwrap();
                assert!(
                    st.pending.is_none(),
                    "chunk {update_frames} arrived out of causal order"
                );
            }
            _ => {}
        }
        if target_vv
            .as_ref()
            .is_some_and(|tv| doc_b.oplog_vv().includes_vv(tv))
        {
            break;
        }
    }

    assert!(
        update_frames >= 3,
        "expected >= 3 chunked catch-up frames, got {update_frames}"
    );
    assert_eq!(doc_b.oplog_vv(), doc_a.oplog_vv());
    assert_eq!(doc_b.get_deep_value(), doc_a.get_deep_value());
    let _ = stop_tx.send(());
}
