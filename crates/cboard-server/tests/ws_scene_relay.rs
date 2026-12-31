//! Relay scene updates reach a server's open `/ws/scene/:project` sockets as "changed" hints:
//! one per remote update that changed the scene, none for replays or rejected updates, and no
//! echo of the imported update back to the relay. In-process relay, TempDir SQLite.

mod common;

use cboard_core::scene::SceneOp;
use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_relay::{build_router, serve, RelayConfig};
use cboard_storage::{projects, users, Db};
use cboard_sync::{
    client::{ws_room_url, TAG_UPDATE, TAG_VV},
    scene_store::{migrate_all, Origin, SceneStore},
    SceneRoomInvite, SyncManager,
};
use common::{TestApp, ORIGIN};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    MaybeTlsStream, WebSocketStream,
};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
const WAIT: Duration = Duration::from_secs(30);

struct PeerA {
    scene: Arc<SceneStore>,
    mgr: SyncManager,
}

impl PeerA {
    /// Commits one scene write and announces it to the relay room loop; returns its update.
    async fn edit(&self, project: &str, title: &str) -> Vec<u8> {
        let ops: Vec<SceneOp> = serde_json::from_value(
            json!([{"op": "create", "kind": "NotebookDoc", "meta": {"title": title}}]),
        )
        .unwrap();
        let out = self
            .scene
            .write_ops(project, &ops, Origin::Local)
            .await
            .unwrap();
        self.mgr.notify_scene_change(project);
        out.update
    }
}

/// Peer A (a second app without HTTP) shares a project; app B joins it. Returns the project id
/// and the scene room, with B's room loop running through its real `SyncManager`.
async fn share_and_join(
    dir: &Path,
    relay_url: &str,
    b: &TestApp,
) -> (PeerA, String, SceneRoomInvite) {
    let db = Arc::new(Db::open(dir.join("a.db")).unwrap());
    migrate_all(&db).unwrap();
    let user = SystemIdGen.new_id().to_string();
    db.write(|c| users::create(c, SystemClock.now(), &user, None, Some("A")))
        .unwrap();
    let project = projects::create(
        &db,
        &SystemIdGen,
        SystemClock.now(),
        &user,
        "Shared",
        "private",
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let scene = Arc::new(SceneStore::new(Arc::clone(&db)));
    let mgr = SyncManager::new(Arc::clone(&db), user, None).with_scene(Arc::clone(&scene));
    let invite = mgr.share(&project, relay_url, None).await.unwrap();
    let scene_room = invite
        .scene_room
        .clone()
        .expect("a share creates a scene room");
    let joined = b
        .state
        .as_ref()
        .unwrap()
        .sync
        .join(&invite.format())
        .await
        .unwrap();
    assert_eq!(joined, project);
    (PeerA { scene, mgr }, project, scene_room)
}

async fn start_relay(dir: &Path) -> String {
    let app = build_router(RelayConfig {
        db_path: dir.join("relay.db"),
        admin_key: None,
    })
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = serve(listener, app, std::future::pending::<()>()).await;
    });
    url
}

async fn room_socket(relay_url: &str, room: &SceneRoomInvite) -> Socket {
    let mut req = ws_room_url(relay_url, &room.room_id)
        .unwrap()
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", room.share_token)).unwrap(),
    );
    connect_async(req).await.unwrap().0
}

fn frame(tag: u8, payload: &[u8]) -> Message {
    let mut f = vec![tag];
    f.extend_from_slice(payload);
    Message::Binary(f.into())
}

/// Next binary frame of `tag` (payload), skipping other frames.
async fn next_frame(ws: &mut Socket, tag: u8) -> Vec<u8> {
    loop {
        let m = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("no frame within WAIT")
            .expect("socket closed")
            .unwrap();
        if let Message::Binary(b) = m {
            if b.first() == Some(&tag) {
                return b[1..].to_vec();
            }
        }
    }
}

/// An observer in the room: it asks for the relay's VV and waits for the answer, which proves
/// the relay lists it as a peer before anything is committed.
async fn observer(relay_url: &str, room: &SceneRoomInvite) -> Socket {
    let mut ws = room_socket(relay_url, room).await;
    ws.send(frame(TAG_VV, &loro::VersionVector::default().encode()))
        .await
        .unwrap();
    next_frame(&mut ws, TAG_VV).await;
    ws
}

/// A `/ws/scene/:project` client of B, past its `ready` message.
async fn scene_client(app: &TestApp, addr: std::net::SocketAddr, project: &str) -> Socket {
    let mut req = format!("ws://{addr}/ws/scene/{project}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("origin", HeaderValue::from_str(ORIGIN).unwrap());
    req.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("cboard_session={}", app.cookie.clone().unwrap())).unwrap(),
    );
    let mut ws = connect_async(req).await.unwrap().0;
    assert_eq!(text(&mut ws).await["type"], "ready");
    ws
}

async fn text(ws: &mut Socket) -> Value {
    loop {
        match tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("no frame within WAIT")
            .expect("socket closed")
            .unwrap()
        {
            Message::Text(t) => return serde_json::from_str(t.as_str()).unwrap(),
            Message::Binary(_) | Message::Close(_) => panic!("text frame expected"),
            _ => continue,
        }
    }
}

async fn app_b() -> (TestApp, std::net::SocketAddr) {
    let mut app = TestApp::new();
    app.login().await;
    let addr = app.serve().await;
    (app, addr)
}

/// The next message's type. A change also says which revision it has reached.
async fn hint(ws: &mut Socket) -> Value {
    let message = text(ws).await;
    assert!(message["revision"].is_u64(), "{message}");
    message["type"].clone()
}

#[tokio::test]
async fn a_remote_scene_commit_sends_a_changed_hint_and_noops_and_rejects_do_not() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let (b, addr) = app_b().await;
    let (a, project, room) = share_and_join(tmp.path(), &relay, &b).await;
    let mut client = scene_client(&b, addr, &project).await;
    let mut rogue = room_socket(&relay, &room).await;

    let first = a.edit(&project, "One").await;
    assert_eq!(hint(&mut client).await, "changed", "remote commit");

    // A replay (nothing new) and a legacy-format update (rejected) must not hint.
    let rejected = b.state.as_ref().unwrap().scene.rejected_remote_imports();
    rogue.send(frame(TAG_UPDATE, &first)).await.unwrap();
    let legacy = loro::LoroDoc::new();
    legacy
        .get_map("project")
        .insert("id", project.as_str())
        .unwrap();
    legacy.get_map("boards").insert("b1", "{}").unwrap();
    legacy.commit();
    rogue
        .send(frame(
            TAG_UPDATE,
            &legacy.export(loro::ExportMode::Snapshot).unwrap(),
        ))
        .await
        .unwrap();
    common_wait("B rejects the legacy update", || {
        b.state.as_ref().unwrap().scene.rejected_remote_imports() > rejected
    })
    .await;

    // Sentinel: the next hint belongs to this edit, so the two frames above produced none.
    a.edit(&project, "Two").await;
    assert_eq!(hint(&mut client).await, "changed", "sentinel edit");
}

#[tokio::test]
async fn an_imported_remote_update_is_not_echoed_back_to_the_relay() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let (b, addr) = app_b().await;
    let (a, project, room) = share_and_join(tmp.path(), &relay, &b).await;
    let mut client = scene_client(&b, addr, &project).await;
    let mut watcher = observer(&relay, &room).await;

    let e1 = a.edit(&project, "One").await;
    assert_eq!(hint(&mut client).await, "changed");
    let e2 = a.edit(&project, "Two").await;
    // Connection-time handshake frames (empty deltas) may precede edit 1; from edit 1 onward the
    // room must carry exactly A's two updates.
    let mut seen = Vec::new();
    while seen.last() != Some(&e2) {
        let f = next_frame(&mut watcher, TAG_UPDATE).await;
        if f == e1 || !seen.is_empty() {
            seen.push(f);
        }
    }
    assert_eq!(seen, [e1, e2], "only A's updates, none from B");
}

async fn common_wait(what: &str, check: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
