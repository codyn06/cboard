//! Files used by a shared scene (images, PDFs) reach the other computers through the scene's
//! relay room. In-process relay, TempDir SQLite.

mod common;

use cboard_sync::scene_store::Origin;
use common::{ops, peer, peer_telling, start_relay, wait_until, Peer};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

fn png(seed: u8, len: usize) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.resize(len, seed);
    data
}

fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn store(p: &Peer, project: &str, data: &[u8], mime: &str, kind: &str) -> String {
    let hash = sha(data);
    p.db.write(|c| {
        c.execute(
            "INSERT INTO project_assets
               (project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'someone', 'human')",
            params![project, hash, mime, kind, data.len() as i64, data],
        )
    })
    .unwrap();
    hash
}

fn stored(p: &Peer, project: &str, hash: &str) -> Option<(String, String, Vec<u8>)> {
    p.db.writer()
        .query_row(
            "SELECT mime, asset_kind, data FROM project_assets
             WHERE project_id = ?1 AND sha256 = ?2",
            params![project, hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .unwrap()
}

/// Puts an image with this hash on a new canvas and announces the change.
async fn show(p: &Peer, project: &str, hash: &str) {
    p.scene
        .write_ops(
            project,
            &ops(&format!(
                r#"[{{"op":"create","kind":"SpatialCanvas","client_id":"c"}},
                    {{"op":"create","kind":"ImageNode","parent":"$c","meta":{{"asset":"{hash}"}}}}]"#
            )),
            Origin::Local,
        )
        .await
        .unwrap();
    p.mgr.notify_scene_change(project);
}

#[tokio::test]
async fn files_of_a_shared_scene_reach_the_other_computer() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Files");

    // Added before the project is shared, and a PDF as well as an image.
    let before = store(&a, &pid, &png(1, 5_000), "image/png", "image");
    show(&a, &pid, &before).await;
    let pdf = b"%PDF-1.7 not a real one".to_vec();
    let pdf_hash = store(&a, &pid, &pdf, "application/pdf", "pdf");
    a.scene
        .write_ops(
            &pid,
            &ops(&format!(
                r#"[{{"op":"create","kind":"NotebookDoc","client_id":"n"}},
                    {{"op":"create","kind":"PdfDocument","parent":"$n","meta":{{"asset":"{pdf_hash}","page_count":1}}}}]"#
            )),
            Origin::Local,
        )
        .await
        .unwrap();
    // Not used by anything in the scene, so it stays here.
    let unused = store(&a, &pid, &png(9, 100), "image/png", "image");

    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();
    wait_until("B has the files used before the share", || async {
        stored(&b, &pid, &before).is_some() && stored(&b, &pid, &pdf_hash).is_some()
    })
    .await;
    assert_eq!(
        stored(&b, &pid, &before).unwrap(),
        ("image/png".into(), "image".into(), png(1, 5_000))
    );
    assert_eq!(
        stored(&b, &pid, &pdf_hash).unwrap(),
        ("application/pdf".into(), "pdf".into(), pdf)
    );

    // Both ways while connected; larger than one WebSocket frame may be.
    let big = png(2, 9 * 1024 * 1024);
    let live = store(&b, &pid, &big, "image/png", "image");
    show(&b, &pid, &live).await;
    wait_until("A has the file that B added", || async {
        stored(&a, &pid, &live).is_some()
    })
    .await;
    assert_eq!(stored(&a, &pid, &live).unwrap().2, big);
    assert_eq!(stored(&b, &pid, &unused), None);
}

/// The scene names a file before the relay has it: it arrives once someone can upload it.
#[tokio::test]
async fn a_file_that_comes_after_its_node_is_still_fetched() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Late");
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();

    let data = png(3, 2_000);
    show(&a, &pid, &sha(&data)).await;
    wait_until("B has the node", || async {
        b.count("scene_nodes", &pid) == a.count("scene_nodes", &pid)
            && a.count("scene_nodes", &pid) > 0
    })
    .await;
    assert_eq!(stored(&b, &pid, &sha(&data)), None);

    let hash = store(&a, &pid, &data, "image/png", "image");
    a.mgr.notify_scene_change(&pid);
    wait_until("B has the late file", || async {
        stored(&b, &pid, &hash).is_some()
    })
    .await;
}

/// An open view reads again when told that the scene changed. A file that arrives changes no
/// node, so its arrival has to be told too.
#[tokio::test]
async fn the_arrival_of_a_file_is_told_to_the_open_views() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    // Each time B is told, how many files it holds.
    let told: Arc<Mutex<Vec<i64>>> = Arc::default();
    let db: Arc<Mutex<Option<Arc<cboard_storage::Db>>>> = Arc::default();
    let cb = {
        let (told, db) = (Arc::clone(&told), Arc::clone(&db));
        Arc::new(move |project: &str| {
            if let Some(db) = db.lock().unwrap().as_ref() {
                let files = db
                    .writer()
                    .query_row(
                        "SELECT count(*) FROM project_assets WHERE project_id = ?1",
                        [project],
                        |r| r.get(0),
                    )
                    .unwrap();
                told.lock().unwrap().push(files);
            }
        })
    };
    let b = peer_telling(&tmp.path().join("b.db"), Some(cb));
    *db.lock().unwrap() = Some(Arc::clone(&b.db));
    let pid = a.new_project("Told");
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();

    // The nodes come first, and telling of them is not telling of the files.
    let image = png(6, 2_000);
    let pdf = b"%PDF-1.7 arrives later".to_vec();
    show(&a, &pid, &sha(&image)).await;
    a.scene
        .write_ops(
            &pid,
            &ops(&format!(
                r#"[{{"op":"create","kind":"NotebookDoc","client_id":"n"}},
                    {{"op":"create","kind":"PdfDocument","parent":"$n","meta":{{"asset":"{}","page_count":1}}}}]"#,
                sha(&pdf)
            )),
            Origin::Local,
        )
        .await
        .unwrap();
    a.mgr.notify_scene_change(&pid);
    wait_until("B has the nodes", || async {
        b.count("scene_nodes", &pid) == a.count("scene_nodes", &pid)
            && told.lock().unwrap().contains(&0)
    })
    .await;

    store(&a, &pid, &image, "image/png", "image");
    store(&a, &pid, &pdf, "application/pdf", "pdf");
    a.mgr.notify_scene_change(&pid);
    wait_until("B is told once it has both files", || async {
        told.lock().unwrap().contains(&2)
    })
    .await;
}

/// Room members are not trusted with what they upload under a hash or call an image.
#[tokio::test]
async fn a_file_that_is_no_image_or_pdf_is_not_kept() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Odd");
    let odd = b"<html>not an image</html>".to_vec();
    let odd_hash = store(&a, &pid, &odd, "image/png", "image");
    show(&a, &pid, &odd_hash).await;
    show(&a, &pid, "not-a-hash").await;
    let good = store(&a, &pid, &png(4, 500), "image/png", "image");
    show(&a, &pid, &good).await;

    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();
    wait_until("B has the good file", || async {
        stored(&b, &pid, &good).is_some()
    })
    .await;
    // One pass handles every file, so a second one shows that the odd one was refused.
    let next = store(&a, &pid, &png(5, 500), "image/png", "image");
    show(&a, &pid, &next).await;
    wait_until("B has the next file", || async {
        stored(&b, &pid, &next).is_some()
    })
    .await;
    assert_eq!(stored(&b, &pid, &odd_hash), None);
}

#[tokio::test]
async fn a_relay_that_never_stops_sending_cannot_fill_the_memory() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = socket.read(&mut [0; 4096]).await;
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
        let junk = vec![0u8; 1024 * 1024];
        let mut sent = 0usize;
        while sent < 500 && socket.write_all(&junk).await.is_ok() {
            sent += 1;
        }
        sent
    });
    let http = reqwest::Client::new();
    let got = cboard_sync::client::download_blob(&http, &url, "r", "t", &"0".repeat(64)).await;
    assert!(matches!(
        got,
        Err(cboard_sync::SyncError::PayloadTooLarge(_))
    ));
    drop(http);
    assert!(server.await.unwrap() < 100);
}
