//! Integration tests for `cboard-relay`: admin key auth, room token auth, 3 MiB blob upload
//! (validating DefaultBodyLimit > 2 MiB), digest verification, and SQLite restart recovery.

use cboard_relay::{build_router, serve, RelayConfig, TAG_UPDATE, TAG_VV};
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
    let tmp = tempfile::tempdir().unwrap();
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
