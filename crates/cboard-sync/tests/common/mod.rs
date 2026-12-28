//! Shared fixtures for relay sync tests: an in-process relay and peers on TempDir SQLite files.
#![allow(dead_code)]

use cboard_core::scene::SceneOp;
use cboard_core::seams::{Clock, IdGen, SystemClock, SystemIdGen};
use cboard_relay::{build_router, serve, RelayConfig};
use cboard_storage::{projects, users, Db};
use cboard_sync::{
    scene::{project, SceneRow},
    scene_room::SceneChangedFn,
    scene_store::{migrate_all, SceneStore},
    SyncManager,
};
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::oneshot;

pub struct Relay {
    pub url: String,
    pub db_path: PathBuf,
    stop: Option<oneshot::Sender<()>>,
}

impl Relay {
    pub fn room_updates(&self) -> i64 {
        rusqlite::Connection::open(&self.db_path)
            .unwrap()
            .query_row("SELECT count(*) FROM room_updates", [], |r| r.get(0))
            .unwrap()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

pub async fn start_relay(dir: &Path) -> Relay {
    let db_path = dir.join("relay.db");
    let app = build_router(RelayConfig {
        db_path: db_path.clone(),
        admin_key: None,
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
    Relay {
        url,
        db_path,
        stop: Some(tx),
    }
}

pub struct Peer {
    pub db: Arc<Db>,
    pub user: String,
    pub scene: Arc<SceneStore>,
    pub mgr: SyncManager,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.mgr.shutdown();
    }
}

pub fn peer(path: &Path) -> Peer {
    peer_telling(path, None)
}

/// A peer that calls `on_changed` as the server does, to tell its open views.
pub fn peer_telling(path: &Path, on_changed: Option<SceneChangedFn>) -> Peer {
    let db = Arc::new(Db::open(path).unwrap());
    migrate_all(&db).unwrap();
    let user = SystemIdGen.new_id().to_string();
    db.write(|conn| users::create(conn, SystemClock.now(), &user, None, Some("You")))
        .unwrap();
    let scene = Arc::new(SceneStore::new(Arc::clone(&db)));
    let mut mgr =
        SyncManager::new(Arc::clone(&db), user.clone(), None).with_scene(Arc::clone(&scene));
    if let Some(cb) = on_changed {
        mgr = mgr.with_scene_changed(cb);
    }
    Peer {
        db,
        user,
        scene,
        mgr,
    }
}

impl Peer {
    pub fn new_project(&self, title: &str) -> String {
        let p = projects::create(
            &self.db,
            &SystemIdGen,
            SystemClock.now(),
            &self.user,
            title,
            "private",
        )
        .unwrap();
        p["id"].as_str().unwrap().to_owned()
    }

    pub async fn rows(&self, project_id: &str) -> Vec<SceneRow> {
        self.scene.read(project_id, |d| project(d).0).await.unwrap()
    }

    /// Compared decoded: the encoded bytes depend on hash-map order.
    pub async fn vv(&self, project_id: &str) -> loro::VersionVector {
        self.scene.read(project_id, |d| d.oplog_vv()).await.unwrap()
    }

    pub fn count(&self, table: &str, project_id: &str) -> i64 {
        self.db
            .writer()
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE project_id = ?1"),
                [project_id],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// The projected `scene_nodes` rows as stored in SQLite.
    pub fn scene_node_rows(&self, project_id: &str) -> Vec<(String, String, String)> {
        let conn = self.db.writer();
        let mut st = conn
            .prepare("SELECT node_id, kind, meta FROM scene_nodes WHERE project_id = ?1 ORDER BY node_id")
            .unwrap();
        st.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}

pub fn ops(json: &str) -> Vec<SceneOp> {
    serde_json::from_str(json).unwrap()
}

/// Polls `check` every 50 ms until it holds, failing with `what` after 30 s.
pub async fn wait_until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A raw WebSocket client in `room` (a rogue room member).
pub async fn connect_room(
    relay_url: &str,
    room_id: &str,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue};
    let mut req = cboard_sync::client::ws_room_url(relay_url, room_id)
        .unwrap()
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

/// A journal entry of a person, as older versions stored it; sync still carries them.
pub fn add_journal_entry(db: &Db, project: &str, user: &str, title: &str, body: &str) -> String {
    let id = SystemIdGen.new_id().to_string();
    let at = SystemClock.now().to_string();
    db.writer()
        .execute(
            "INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title, body_md, created_at, updated_at)
             VALUES (?1, ?2, 'human', 'human', ?3, 'note', ?4, ?5, ?6, ?6)",
            (&id, project, user, title, body, at),
        )
        .unwrap();
    id
}
