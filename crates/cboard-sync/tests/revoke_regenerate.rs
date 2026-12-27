//! Contract tests for `SyncManager::revoke`, `SyncManager::regenerate`, `RevokeOutcome`, and
//! `cboard_sync::client::delete_room`:
//! - Unknown project -> `SyncError::NotFound`.
//! - Unshared project `revoke` -> idempotent `RevokeOutcome { revoked: false, remote_revoked: false, warning: None }`.
//! - Shared project `revoke` -> deletes legacy + scene rooms remotely, clears local rows,
//!   returns `RevokeOutcome { revoked: true, remote_revoked: true, warning: None }`, disconnects peers.
//! - Unreachable/blackholed relay `revoke` -> completes within bounded timeout (<= ~9 s), still
//!   cleans local rows, returns `RevokeOutcome { revoked: true, remote_revoked: false, warning: Some(_) }`.
//! - `regenerate`: validates project existence, falls back to existing `relay_url` (`InvalidInvite`
//!   if unshared & omitted), mints distinct new legacy + scene rooms, revokes old rooms, AND preserves
//!   working existing rooms locally & remotely when creation fails (create-before-revoke invariant).

mod common;

use cboard_relay::{build_router, serve, RelayConfig};
use cboard_sync::{
    client::delete_room, get_project_sync, scene_room::get_scene_room, RevokeOutcome, SyncError,
};
use common::{peer, start_relay, wait_until};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, Mutex};

async fn start_relay_with_admin(
    db_path: PathBuf,
    admin_key: &str,
) -> (String, oneshot::Sender<()>) {
    let app = build_router(RelayConfig {
        db_path,
        admin_key: Some(admin_key.to_owned()),
    })
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, app, async move {
            let _ = rx.await;
        })
        .await;
    });
    (url, tx)
}

fn relay_room_exists(db_path: &PathBuf, room_id: &str) -> bool {
    rusqlite::Connection::open(db_path)
        .unwrap()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM rooms WHERE room_id = ?1)",
            [room_id],
            |r| r.get(0),
        )
        .unwrap()
}

fn relay_room_count(db_path: &PathBuf) -> i64 {
    rusqlite::Connection::open(db_path)
        .unwrap()
        .query_row("SELECT count(*) FROM rooms", [], |r| r.get(0))
        .unwrap()
}

async fn closed_port_url() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}")
}

#[tokio::test]
async fn revoke_handles_missing_unshared_shared_and_idempotency() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));

    // 1. Unknown project -> NotFound
    let err = a
        .mgr
        .revoke("019a4000-0000-7000-8000-000000000999")
        .await
        .expect_err("unknown project must return NotFound");
    assert!(matches!(err, SyncError::NotFound(_)), "got {err:?}");

    // 2. Unshared project -> idempotent noop
    let pid = a.new_project("Revoke Me");
    let unshared = a.mgr.revoke(&pid).await.unwrap();
    assert_eq!(
        unshared,
        RevokeOutcome {
            revoked: false,
            remote_revoked: false,
            warning: None,
        }
    );

    // 3. Share -> creates both legacy and scene rooms on relay and locally
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    let legacy_room = invite.room_id.clone();
    let scene_room = invite
        .scene_room
        .as_ref()
        .expect("share must create scene room")
        .room_id
        .clone();
    assert_eq!(a.count("project_sync_rooms", &pid), 1);
    assert_eq!(a.count("project_scene_rooms", &pid), 1);
    assert!(relay_room_exists(&relay.db_path, &legacy_room));
    assert!(relay_room_exists(&relay.db_path, &scene_room));

    // 4. delete_room treats 404 as already deleted
    let http = reqwest::Client::new();
    delete_room(&http, &relay.url, "nonexistent-room", "tok")
        .await
        .expect("404 from DELETE /rooms must be treated as already deleted");

    // 5. Revoke deletes both remote rooms and cleans local tables
    let outcome = a.mgr.revoke(&pid).await.unwrap();
    assert_eq!(
        outcome,
        RevokeOutcome {
            revoked: true,
            remote_revoked: true,
            warning: None,
        }
    );
    assert_eq!(a.count("project_sync_rooms", &pid), 0);
    assert_eq!(a.count("project_scene_rooms", &pid), 0);
    assert!(!relay_room_exists(&relay.db_path, &legacy_room));
    assert!(!relay_room_exists(&relay.db_path, &scene_room));

    // 6. Repeat revoke is idempotent
    let repeat = a.mgr.revoke(&pid).await.unwrap();
    assert_eq!(
        repeat,
        RevokeOutcome {
            revoked: false,
            remote_revoked: false,
            warning: None,
        }
    );
}

#[tokio::test]
async fn revoke_against_closed_port_cleans_local_with_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Closed Relay");
    let _ = a.mgr.share(&pid, &relay.url, None).await.unwrap();

    // Point stored relay_url at a closed port to simulate an unreachable relay.
    let dead_url = closed_port_url().await;
    a.db.write(|conn| {
        conn.execute(
            "UPDATE project_sync_rooms SET relay_url = ?2 WHERE project_id = ?1",
            rusqlite::params![&pid, &dead_url],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();

    let start = Instant::now();
    let outcome = a.mgr.revoke(&pid).await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(9));
    assert!(outcome.revoked);
    assert!(!outcome.remote_revoked);
    assert!(
        outcome.warning.is_some(),
        "expected warning on failed remote revoke"
    );
    assert_eq!(a.count("project_sync_rooms", &pid), 0);
    assert_eq!(a.count("project_scene_rooms", &pid), 0);
}

#[tokio::test]
async fn revoke_against_blackholed_relay_finishes_within_bounded_timeout() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Stalled Relay");
    let _ = a.mgr.share(&pid, &relay.url, None).await.unwrap();

    // Blackhole listener: accepts TCP connections and holds them open without replying.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_url = format!("http://{}", listener.local_addr().unwrap());
    let held_sockets = Arc::new(Mutex::new(Vec::new()));
    let held_bg = Arc::clone(&held_sockets);
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                res = listener.accept() => {
                    if let Ok((sock, _)) = res {
                        held_bg.lock().await.push(sock);
                    } else {
                        break;
                    }
                }
            }
        }
    });

    a.db.write(|conn| {
        conn.execute(
            "UPDATE project_sync_rooms SET relay_url = ?2 WHERE project_id = ?1",
            rusqlite::params![&pid, &stall_url],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();

    let start = Instant::now();
    let outcome = a.mgr.revoke(&pid).await.unwrap();
    let elapsed = start.elapsed();

    let _ = stop_tx.send(());
    drop(held_sockets);

    assert!(
        elapsed <= Duration::from_secs(9),
        "revoke against blackholed relay took {elapsed:?}, exceeding ~9 s bound"
    );
    assert!(outcome.revoked);
    assert!(!outcome.remote_revoked);
    assert!(outcome.warning.is_some());
    assert_eq!(a.count("project_sync_rooms", &pid), 0);
    assert_eq!(a.count("project_scene_rooms", &pid), 0);
}

#[tokio::test]
async fn regenerate_rotates_rooms_and_enforces_create_before_revoke() {
    let tmp = tempfile::tempdir().unwrap();
    let relay_db = tmp.path().join("relay-admin.db");
    let (relay_url, stop_relay) = start_relay_with_admin(relay_db.clone(), "good-key").await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));

    // 1. Unknown project -> NotFound
    let err = a
        .mgr
        .regenerate(
            "019a4000-0000-7000-8000-000000000999",
            Some(&relay_url),
            Some("good-key"),
        )
        .await
        .expect_err("unknown project must return NotFound");
    assert!(matches!(err, SyncError::NotFound(_)), "got {err:?}");

    // 2. Unshared project without relay_url -> InvalidInvite
    let pid = a.new_project("Rotate Me");
    let err = a
        .mgr
        .regenerate(&pid, None, Some("good-key"))
        .await
        .expect_err("unshared project without relay_url must return InvalidInvite");
    assert!(matches!(err, SyncError::InvalidInvite(_)), "got {err:?}");

    // 3. Initial share with valid admin key
    let old_invite = a
        .mgr
        .share(&pid, &relay_url, Some("good-key"))
        .await
        .unwrap();
    let old_legacy = get_project_sync(&a.db, &pid).unwrap().unwrap();
    let old_scene = get_scene_room(&a.db, &pid).unwrap().unwrap();
    assert_eq!(relay_room_count(&relay_db), 2);

    // 4. CREATE-BEFORE-REVOKE: wrong admin key must fail AND leave old rooms intact locally & remotely
    let err = a
        .mgr
        .regenerate(&pid, None, Some("wrong-key"))
        .await
        .expect_err("wrong admin key must fail regenerate");
    assert!(matches!(err, SyncError::Http(_)), "got {err:?}");

    let still_legacy = get_project_sync(&a.db, &pid).unwrap().unwrap();
    let still_scene = get_scene_room(&a.db, &pid).unwrap().unwrap();
    assert_eq!(still_legacy.room_id, old_legacy.room_id);
    assert_eq!(still_legacy.share_token, old_legacy.share_token);
    assert_eq!(still_scene.room_id, old_scene.room_id);
    assert_eq!(still_scene.share_token, old_scene.share_token);
    assert!(relay_room_exists(&relay_db, &old_legacy.room_id));
    assert!(relay_room_exists(&relay_db, &old_scene.room_id));
    assert_eq!(relay_room_count(&relay_db), 2);

    // 5. CREATE-BEFORE-REVOKE: unreachable relay URL must also preserve existing working rooms
    let dead_url = closed_port_url().await;
    let err = a
        .mgr
        .regenerate(&pid, Some(&dead_url), Some("good-key"))
        .await
        .expect_err("unreachable relay must fail regenerate");
    assert!(matches!(err, SyncError::Http(_)), "got {err:?}");
    let still_legacy_2 = get_project_sync(&a.db, &pid).unwrap().unwrap();
    assert_eq!(still_legacy_2.room_id, old_legacy.room_id);
    assert_eq!(still_legacy_2.relay_url, relay_url);
    assert!(relay_room_exists(&relay_db, &old_legacy.room_id));
    assert!(relay_room_exists(&relay_db, &old_scene.room_id));

    // Existing invite still works after failed regenerations.
    let joined_before = b.mgr.join(&old_invite.format()).await.unwrap();
    assert_eq!(joined_before, pid);

    // 6. Successful regenerate with relay_url = None falls back to existing relay_url,
    //    mints distinct new legacy + scene rooms, updates local rows, and revokes old rooms.
    let regen_outcome = a
        .mgr
        .regenerate(&pid, None, Some("good-key"))
        .await
        .unwrap();
    assert!(regen_outcome.old_revoked);
    assert!(regen_outcome.warning.is_none());
    let new_invite = regen_outcome.invite;
    assert_eq!(new_invite.relay_url, relay_url);
    assert_ne!(new_invite.room_id, old_legacy.room_id);
    assert_ne!(new_invite.share_token, old_legacy.share_token);
    let new_scene = new_invite.scene_room.as_ref().expect("new scene room");
    assert_ne!(new_scene.room_id, old_scene.room_id);
    assert_ne!(new_scene.share_token, old_scene.share_token);

    let stored_legacy = get_project_sync(&a.db, &pid).unwrap().unwrap();
    let stored_scene = get_scene_room(&a.db, &pid).unwrap().unwrap();
    assert_eq!(stored_legacy.room_id, new_invite.room_id);
    assert_eq!(stored_scene.room_id, new_scene.room_id);

    wait_until("old relay rooms deleted after regenerate", || async {
        !relay_room_exists(&relay_db, &old_legacy.room_id)
            && !relay_room_exists(&relay_db, &old_scene.room_id)
    })
    .await;
    assert!(relay_room_exists(&relay_db, &new_invite.room_id));
    assert!(relay_room_exists(&relay_db, &new_scene.room_id));

    // A fresh peer can join via the new invite.
    let c = peer(&tmp.path().join("c.db"));
    let joined_after = c.mgr.join(&new_invite.format()).await.unwrap();
    assert_eq!(joined_after, pid);

    let _ = stop_relay.send(());
}

#[tokio::test]
async fn concurrent_regenerate_and_revoke_serialize_without_phantom_rooms() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Concurrent Race");

    for iter in 0..4 {
        let _ = a.mgr.share(&pid, &relay.url, None).await.unwrap();

        // Race `regenerate(None)` and `revoke()` concurrently under the per-project lock.
        // Regardless of which runs first:
        // - If `revoke` runs first, `regenerate(None)` sees no room and returns `InvalidInvite`,
        //   leaving 0 local rows and 0 relay rooms.
        // - If `regenerate` runs first, `revoke` runs second and deletes the newly minted rooms,
        //   also leaving 0 local rows and 0 relay rooms.
        let (regen_res, revoke_res) =
            tokio::join!(a.mgr.regenerate(&pid, None, None), a.mgr.revoke(&pid));
        assert!(
            revoke_res.is_ok(),
            "iter {iter}: revoke failed: {revoke_res:?}"
        );
        if let Err(e) = &regen_res {
            assert!(
                matches!(e, SyncError::InvalidInvite(_)),
                "iter {iter}: unexpected regenerate error: {e:?}"
            );
        }
        assert_eq!(a.count("project_sync_rooms", &pid), 0);
        assert_eq!(a.count("project_scene_rooms", &pid), 0);
        assert!(get_project_sync(&a.db, &pid).unwrap().is_none());
        assert!(get_scene_room(&a.db, &pid).unwrap().is_none());
        assert_eq!(
            relay_room_count(&relay.db_path),
            0,
            "iter {iter}: no phantom relay rooms may survive concurrent regenerate+revoke"
        );
    }
}

#[tokio::test]
async fn regenerate_midflight_push_failure_cleans_up_minted_relay_room() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Midflight Cleanup");
    let old_invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();

    // Minimal fake relay: succeeds on POST /rooms, closes WS immediately so `push_update_once`
    // fails, and records any DELETE /rooms/{id} cleanup call.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_url = format!("http://{}", listener.local_addr().unwrap());
    let deleted_rooms = Arc::new(Mutex::new(Vec::<String>::new()));
    let deleted_bg = Arc::clone(&deleted_rooms);
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                res = listener.accept() => {
                    let Ok((mut sock, _)) = res else { break; };
                    let deleted = Arc::clone(&deleted_bg);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let Ok(n) = sock.read(&mut buf).await else { return; };
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req.lines().next().unwrap_or("");
                        if first_line.starts_with("POST /rooms ") {
                            let body = r#"{"room_id":"minted-temp-room","share_token":"minted-tok"}"#;
                            let resp = format!(
                                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        } else if first_line.starts_with("DELETE /rooms/") {
                            let room_id = first_line
                                .split_whitespace()
                                .nth(1)
                                .unwrap_or("")
                                .trim_start_matches("/rooms/")
                                .to_owned();
                            deleted.lock().await.push(room_id);
                            let body = r#"{"ok":true}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        } else {
                            let _ = sock
                                .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    });
                }
            }
        }
    });

    let err = a
        .mgr
        .regenerate(&pid, Some(&mock_url), None)
        .await
        .expect_err("midflight push failure must return error");
    assert!(matches!(err, SyncError::Ws(_)), "got {err:?}");

    let _ = stop_tx.send(());

    // Newly minted room was rolled back on the target relay AND old rooms remain intact.
    assert_eq!(deleted_rooms.lock().await.as_slice(), ["minted-temp-room"]);
    let kept = get_project_sync(&a.db, &pid).unwrap().unwrap();
    assert_eq!(kept.room_id, old_invite.room_id);
    assert!(relay_room_exists(&relay.db_path, &old_invite.room_id));
}

#[tokio::test]
async fn regenerate_reports_warning_when_old_room_delete_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let r1_dir = tmp.path().join("r1");
    let r2_dir = tmp.path().join("r2");
    std::fs::create_dir_all(&r1_dir).unwrap();
    std::fs::create_dir_all(&r2_dir).unwrap();
    let relay_1 = start_relay(&r1_dir).await;
    let relay_2 = start_relay(&r2_dir).await;
    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Old Delete Fails");
    let _old = a.mgr.share(&pid, &relay_1.url, None).await.unwrap();

    // Point old relay_url at a closed port so deleting the old rooms fails while creating on relay_2 succeeds.
    let dead_url = closed_port_url().await;
    a.db.write(|conn| {
        conn.execute(
            "UPDATE project_sync_rooms SET relay_url = ?2 WHERE project_id = ?1",
            rusqlite::params![&pid, &dead_url],
        )?;
        Ok::<_, rusqlite::Error>(())
    })
    .unwrap();

    let outcome = a
        .mgr
        .regenerate(&pid, Some(&relay_2.url), None)
        .await
        .unwrap();
    assert!(!outcome.old_revoked);
    assert!(
        outcome.warning.is_some(),
        "expected warning when old room delete fails"
    );
    assert_eq!(outcome.invite.relay_url, relay_2.url);
    assert!(relay_room_exists(&relay_2.db_path, &outcome.invite.room_id));
    let stored = get_project_sync(&a.db, &pid).unwrap().unwrap();
    assert_eq!(stored.room_id, outcome.invite.room_id);
    assert_eq!(stored.relay_url, relay_2.url);
}

#[tokio::test]
async fn regenerate_scene_room_creation_failure_rolls_back_legacy_and_preserves_existing() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tmp = tempfile::tempdir().unwrap();
    let old_dir = tmp.path().join("old");
    let target_dir = tmp.path().join("target");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::create_dir_all(&target_dir).unwrap();
    let old_relay = start_relay(&old_dir).await;
    let target_relay = start_relay(&target_dir).await;
    let target_addr = target_relay.url.trim_start_matches("http://").to_owned();

    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Preserve Scene Room");
    let old_invite = a.mgr.share(&pid, &old_relay.url, None).await.unwrap();
    let old_scene_id = old_invite
        .scene_room
        .as_ref()
        .expect("initial share must create scene room")
        .room_id
        .clone();

    // Transparent TCP proxy in front of `target_relay`:
    // - Forwards 1st POST /rooms, WebSocket snapshot push, and DELETE /rooms/{id} to real relay.
    // - Fails the 2nd POST /rooms (scene room creation) with HTTP 500.
    // - Forces `Connection: close` on non-WS requests so every HTTP call is inspected cleanly.
    let create_count = Arc::new(AtomicUsize::new(0));
    let deleted_rooms = Arc::new(Mutex::new(Vec::<String>::new()));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", listener.local_addr().unwrap());
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();

    let cc_bg = Arc::clone(&create_count);
    let del_bg = Arc::clone(&deleted_rooms);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                res = listener.accept() => {
                    let Ok((mut client, _)) = res else { break; };
                    let target_addr = target_addr.clone();
                    let cc = Arc::clone(&cc_bg);
                    let del = Arc::clone(&del_bg);
                    tokio::spawn(async move {
                        let mut buf = Vec::with_capacity(4096);
                        let mut tmp_buf = [0u8; 2048];
                        let header_end = loop {
                            let Ok(n) = client.read(&mut tmp_buf).await else { return; };
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&tmp_buf[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos;
                            }
                        };
                        let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                        let body_tail = &buf[header_end + 4..];
                        let first_line = head.lines().next().unwrap_or("");

                        if first_line.starts_with("POST /rooms ") {
                            let n = cc.fetch_add(1, Ordering::SeqCst);
                            if n >= 1 {
                                let body = r#"{"error":"scene room unavailable"}"#;
                                let resp = format!(
                                    "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    body.len(),
                                    body
                                );
                                let _ = client.write_all(resp.as_bytes()).await;
                                return;
                            }
                        } else if first_line.starts_with("DELETE /rooms/") {
                            let room_id = first_line
                                .split_whitespace()
                                .nth(1)
                                .unwrap_or("")
                                .trim_start_matches("/rooms/")
                                .to_owned();
                            del.lock().await.push(room_id);
                        }

                        let is_ws = head.to_ascii_lowercase().contains("upgrade: websocket");
                        let Ok(mut upstream) = tokio::net::TcpStream::connect(&target_addr).await else {
                            return;
                        };
                        if is_ws {
                            if upstream.write_all(&buf).await.is_err() {
                                return;
                            }
                        } else {
                            let mut rewritten = String::new();
                            for (idx, line) in head.split("\r\n").enumerate() {
                                if idx > 0 && line.to_ascii_lowercase().starts_with("connection:") {
                                    continue;
                                }
                                rewritten.push_str(line);
                                rewritten.push_str("\r\n");
                            }
                            rewritten.push_str("Connection: close\r\n\r\n");
                            if upstream.write_all(rewritten.as_bytes()).await.is_err() {
                                return;
                            }
                            if !body_tail.is_empty() && upstream.write_all(body_tail).await.is_err() {
                                return;
                            }
                        }
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                    });
                }
            }
        }
    });

    let err = a
        .mgr
        .regenerate(&pid, Some(&proxy_url), None)
        .await
        .expect_err("scene room creation failure must fail regenerate on scene-synced project");
    assert!(matches!(err, SyncError::Http(_)), "got {err:?}");
    let _ = stop_tx.send(());

    assert_eq!(create_count.load(Ordering::SeqCst), 2);
    assert_eq!(
        deleted_rooms.lock().await.len(),
        1,
        "newly minted legacy room must be rolled back via DELETE /rooms"
    );
    assert_eq!(
        relay_room_count(&target_relay.db_path),
        0,
        "target relay must have 0 lingering rooms after rollback"
    );
    let kept_legacy = get_project_sync(&a.db, &pid).unwrap().unwrap();
    let kept_scene = get_scene_room(&a.db, &pid).unwrap().unwrap();
    assert_eq!(kept_legacy.room_id, old_invite.room_id);
    assert_eq!(kept_legacy.relay_url, old_relay.url);
    assert_eq!(kept_scene.room_id, old_scene_id);
    assert!(relay_room_exists(&old_relay.db_path, &old_invite.room_id));
    assert!(relay_room_exists(&old_relay.db_path, &old_scene_id));
}

#[tokio::test]
async fn regenerate_unshared_project_sets_old_revoked_false() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Unshared Rotate");

    let outcome = a
        .mgr
        .regenerate(&pid, Some(&relay.url), None)
        .await
        .unwrap();
    assert!(!outcome.old_revoked);
    assert!(outcome.warning.is_none());
    assert_eq!(outcome.invite.relay_url, relay.url);
    assert!(relay_room_exists(&relay.db_path, &outcome.invite.room_id));
    let stored = get_project_sync(&a.db, &pid).unwrap().unwrap();
    assert_eq!(stored.room_id, outcome.invite.room_id);
}

#[tokio::test]
async fn stale_room_loop_exits_without_corrupting_rotated_room() {
    let tmp = tempfile::tempdir().unwrap();
    let r1_dir = tmp.path().join("r1");
    let r2_dir = tmp.path().join("r2");
    std::fs::create_dir_all(&r1_dir).unwrap();
    std::fs::create_dir_all(&r2_dir).unwrap();
    let relay_1 = start_relay(&r1_dir).await;
    let relay_2 = start_relay(&r2_dir).await;

    let a = peer(&tmp.path().join("a.db"));
    let pid = a.new_project("Rotate Under Loop");
    let _old_invite = a.mgr.share(&pid, &relay_1.url, None).await.unwrap();
    let old_record = get_project_sync(&a.db, &pid).unwrap().unwrap();

    // Rotate to relay_2 while the original room loop is active.
    let outcome = a
        .mgr
        .regenerate(&pid, Some(&relay_2.url), None)
        .await
        .unwrap();
    // Stop the newly spawned live loop and let any in-flight handshake write finish so its own
    // `persist_room_doc` cannot bump `updated_at` while we test the stale loop.
    a.mgr.stop_room(&pid);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let rotated_before = get_project_sync(&a.db, &pid).unwrap().unwrap();
    assert_eq!(rotated_before.room_id, outcome.invite.room_id);
    assert_ne!(rotated_before.room_id, old_record.room_id);

    // Spawn a fresh run_room_loop holding the stale old_record pointed at a live room on relay_2
    // so the WS handshake succeeds, and assert it exits cleanly without mutating the rotated row.
    let http = reqwest::Client::new();
    let (live_room_id, live_tok) = cboard_sync::client::create_room(&http, &relay_2.url, None)
        .await
        .unwrap();
    let mut stale_live = old_record.clone();
    stale_live.relay_url = relay_2.url.clone();
    stale_live.room_id = live_room_id;
    stale_live.share_token = live_tok;

    let (_cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(cboard_sync::client::run_room_loop(
        Arc::clone(&a.db),
        http,
        a.user.clone(),
        stale_live,
        cmd_rx,
        shutdown_rx,
        None,
    ));
    tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .expect("stale run_room_loop must exit promptly once room_id is absent")
        .unwrap();

    let rotated_after = get_project_sync(&a.db, &pid).unwrap().unwrap();
    assert_eq!(rotated_after.room_id, rotated_before.room_id);
    assert_eq!(rotated_after.loro_snapshot, rotated_before.loro_snapshot);
    assert_eq!(rotated_after.last_synced_vv, rotated_before.last_synced_vv);
    assert_eq!(rotated_after.updated_at, rotated_before.updated_at);
}
