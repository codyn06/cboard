//! Standalone zero-knowledge-friendly Loro CRDT + blob relay server for cboard.
//! Designed to run on a single small Linux VM (e.g. Oracle Cloud Always Free) backed by WAL SQLite.

use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Path, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Router,
};
use cboard_core::presence::AssetNotify;
use futures_util::{SinkExt, StreamExt};
use loro::{ExportMode, IdSpan, LoroDoc, VersionVector, ID};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, watch};

pub const MAX_BLOB_BYTES: usize = 50 * 1024 * 1024;
pub const ROOM_BLOB_QUOTA_BYTES: i64 = 500 * 1024 * 1024;
pub const MAX_WS_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Ephemeral frames (cursors, live strokes) above this payload size are dropped, not relayed.
pub const MAX_EPHEMERAL_BYTES: usize = 64 * 1024;

/// A room's updates are merged once they outweigh the rest of its stored data, but not below this.
const MIN_MERGE_BYTES: usize = 256 * 1024;
/// What a row costs in storage and load time besides its update.
const ROW_COST: usize = 128;

/// A room that nobody used for this long leaves memory. Its updates stay in the database.
const ROOM_IDLE_TIME: Duration = Duration::from_secs(10 * 60);

/// Binary WS frame tags shared with `cboard-sync`.
pub const TAG_VV: u8 = 0x01;
pub const TAG_UPDATE: u8 = 0x02;
/// Relayed to the other peers of the room, never persisted.
pub const TAG_EPHEMERAL: u8 = 0x03;
/// Relayed only when the referenced blob already exists in the room; never persisted.
pub const TAG_ASSET_NOTIFY: u8 = 0x04;

#[derive(Debug, Clone)]
pub struct RelayConfig {
    pub db_path: PathBuf,
    pub admin_key: Option<String>,
}

struct RoomState {
    doc: LoroDoc,
    next_seq: i64,
    /// Size of the largest stored update: after a merge, the merged one.
    base_bytes: usize,
    /// Size of the other stored updates.
    tail_bytes: usize,
    merging: bool,
    peers: HashMap<u64, mpsc::UnboundedSender<Message>>,
    /// When the room was loaded or the last client left.
    last_used: Instant,
    revoked: bool,
    shutdown_tx: watch::Sender<bool>,
}

impl RoomState {
    fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    fn needs_merge(&self) -> bool {
        self.tail_bytes >= self.base_bytes.max(MIN_MERGE_BYTES)
    }
}

/// Stored updates and the one that can take their place.
struct Merge {
    seqs: Vec<i64>,
    update: Vec<u8>,
}

/// Puts a room's stored updates together into one that holds them all, with the full history, so a
/// device that was away for long can still sync. Updates that wait for an earlier one are not in
/// the merged one yet; they and unreadable rows are left out.
///
/// Works from the stored rows, which never change, so the room and the database stay free for
/// others while the updates are put together.
fn plan_merge(db: &Mutex<Connection>, room_id: &str) -> Result<Option<Merge>, String> {
    let rows: Vec<(i64, Vec<u8>)> = db
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .prepare("SELECT seq, update_blob FROM room_updates WHERE room_id = ?1 ORDER BY seq")
        .and_then(|mut stmt| {
            stmt.query_map([room_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .map_err(|e| e.to_string())?;
    let doc = LoroDoc::new();
    for (_, blob) in &rows {
        let _ = doc.import(blob);
    }
    let have = doc.oplog_vv();
    let seqs: Vec<i64> = rows
        .iter()
        .filter(|(_, blob)| {
            LoroDoc::decode_import_blob_meta(blob, true)
                .is_ok_and(|m| have.includes_vv(&m.partial_end_vv))
        })
        .map(|(seq, _)| *seq)
        .collect();
    if seqs.len() < 2 {
        return Ok(None);
    }
    drop(rows);
    let update = doc
        .export(ExportMode::Snapshot)
        .map_err(|e| format!("{e:?}"))?;
    Ok(Some(Merge { seqs, update }))
}

/// Stores a merge in place of its updates, or changes nothing: false when one of them is gone,
/// because the room was deleted meanwhile.
fn store_merge(db: &Mutex<Connection>, room_id: &str, merge: &Merge) -> rusqlite::Result<bool> {
    let mut conn = db.lock().unwrap_or_else(|p| p.into_inner());
    let tx = conn.transaction()?;
    {
        let mut delete = tx.prepare("DELETE FROM room_updates WHERE room_id = ?1 AND seq = ?2")?;
        for seq in &merge.seqs {
            if delete.execute(params![room_id, seq])? != 1 {
                return Ok(false);
            }
        }
    }
    tx.execute(
        "INSERT INTO room_updates (room_id, seq, peer_id, update_blob, created_at)
         VALUES (?1, ?2, 0, ?3, ?4)",
        params![room_id, merge.seqs.last(), merge.update, now_iso()],
    )?;
    tx.commit()?;
    Ok(true)
}

/// Merges the room's updates if they are due, on a thread that may block.
fn merge_if_due(st: &Arc<AppState>, room_id: &str, room: &Arc<Mutex<RoomState>>) {
    {
        let mut r = room.lock().unwrap_or_else(|p| p.into_inner());
        if r.revoked || r.merging || !r.needs_merge() {
            return;
        }
        r.merging = true;
        // Also when it fails: the next try is due after as many updates again.
        r.tail_bytes = 0;
    }
    let (st, room_id, room) = (Arc::clone(st), room_id.to_owned(), Arc::clone(room));
    tokio::task::spawn_blocking(move || {
        let done = plan_merge(&st.db, &room_id).and_then(|merge| {
            let Some(merge) = merge else {
                return Ok(None);
            };
            let stored = store_merge(&st.db, &room_id, &merge).map_err(|e| e.to_string())?;
            Ok(stored.then_some(merge.update.len()))
        });
        let mut r = room.lock().unwrap_or_else(|p| p.into_inner());
        r.merging = false;
        match done {
            Ok(Some(bytes)) => r.base_bytes = bytes,
            Ok(None) => {}
            Err(e) => eprintln!("relay: cannot merge the updates of room {room_id}: {e}"),
        }
    });
}

struct AppState {
    db: Mutex<Connection>,
    admin_key: Option<String>,
    blob_quota: i64,
    max_ws_frame_bytes: usize,
    /// Has the only document of each room. Lock it before a room or the database.
    rooms: Mutex<HashMap<String, Arc<Mutex<RoomState>>>>,
    /// Held by the one load a room may have at a time.
    loads: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    idle_timer_runs: AtomicBool,
    next_conn_id: AtomicU64,
    room_idle_time: Duration,
    /// Runs before each stored update goes into the document of a room that loads.
    #[cfg(test)]
    while_loading: Mutex<Option<LoadHook>>,
}

#[cfg(test)]
type LoadHook = Arc<dyn Fn(&AppState) + Send + Sync>;

fn now_iso() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let dt = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let fmt = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    );
    dt.format(fmt)
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned())
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn random_hex(len_bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; len_bytes];
    getrandom::fill(&mut buf).map_err(|e| format!("randomness error: {e}"))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    raw.strip_prefix("Bearer ").map(str::trim)
}

fn init_db(path: &PathBuf) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
    }
    let conn = Connection::open(path).map_err(|e| format!("cannot open relay db: {e}"))?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))
        .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS rooms (
           room_id TEXT PRIMARY KEY,
           token_hash TEXT NOT NULL,
           created_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS room_updates (
           room_id TEXT NOT NULL REFERENCES rooms(room_id) ON DELETE CASCADE,
           seq INTEGER NOT NULL,
           peer_id INTEGER NOT NULL,
           update_blob BLOB NOT NULL,
           created_at TEXT NOT NULL,
           PRIMARY KEY (room_id, seq)
         );
         CREATE TABLE IF NOT EXISTS room_blobs (
           room_id TEXT NOT NULL REFERENCES rooms(room_id) ON DELETE CASCADE,
           sha256 TEXT NOT NULL,
           mime TEXT NOT NULL,
           byte_size INTEGER NOT NULL,
           data BLOB NOT NULL,
           created_at TEXT NOT NULL,
           PRIMARY KEY (room_id, sha256)
         );",
    )
    .map_err(|e| format!("relay schema init failed: {e}"))?;
    Ok(conn)
}

pub fn build_router(cfg: RelayConfig) -> Result<Router, String> {
    build_router_with_quota(cfg, ROOM_BLOB_QUOTA_BYTES)
}

/// Like [`build_router`] with an explicit per-room blob quota (used by tests).
pub fn build_router_with_quota(cfg: RelayConfig, blob_quota: i64) -> Result<Router, String> {
    build_router_with_limits(cfg, blob_quota, MAX_WS_FRAME_BYTES)
}

/// Like [`build_router`] with explicit blob quota and WebSocket frame limit (used by tests).
pub fn build_router_with_limits(
    cfg: RelayConfig,
    blob_quota: i64,
    max_ws_frame_bytes: usize,
) -> Result<Router, String> {
    let state = new_state(cfg, blob_quota, max_ws_frame_bytes, ROOM_IDLE_TIME)?;
    Ok(router(state))
}

/// Like [`build_router`] with an explicit time until an unused room leaves memory (used by tests).
pub fn build_router_with_idle_time(
    cfg: RelayConfig,
    room_idle_time: Duration,
) -> Result<Router, String> {
    let state = new_state(
        cfg,
        ROOM_BLOB_QUOTA_BYTES,
        MAX_WS_FRAME_BYTES,
        room_idle_time,
    )?;
    Ok(router(state))
}

fn new_state(
    cfg: RelayConfig,
    blob_quota: i64,
    max_ws_frame_bytes: usize,
    room_idle_time: Duration,
) -> Result<Arc<AppState>, String> {
    let conn = init_db(&cfg.db_path)?;
    Ok(Arc::new(AppState {
        db: Mutex::new(conn),
        admin_key: cfg.admin_key.filter(|k| !k.is_empty()),
        blob_quota,
        max_ws_frame_bytes: max_ws_frame_bytes.max(2),
        rooms: Mutex::new(HashMap::new()),
        loads: Mutex::new(HashMap::new()),
        idle_timer_runs: AtomicBool::new(false),
        next_conn_id: AtomicU64::new(1),
        room_idle_time,
        #[cfg(test)]
        while_loading: Mutex::new(None),
    }))
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/rooms", post(create_room))
        .route("/rooms/{room_id}", delete(delete_room))
        .route("/ws/rooms/{room_id}", get(ws_room))
        .route(
            "/rooms/{room_id}/blobs/{sha256}",
            put(put_blob)
                .get(get_blob)
                .head(head_blob)
                .layer(DefaultBodyLimit::max(MAX_BLOB_BYTES)),
        )
        .with_state(state)
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    app: Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

fn verify_room_token(st: &AppState, room_id: &str, headers: &HeaderMap) -> Result<(), StatusCode> {
    let Some(token) = bearer_token(headers) else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    let hash = sha256_hex(token.as_bytes());
    let conn = st.db.lock().unwrap_or_else(|p| p.into_inner());
    let stored: Option<String> = conn
        .query_row(
            "SELECT token_hash FROM rooms WHERE room_id = ?1",
            [room_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    match stored {
        Some(expected) if expected == hash => Ok(()),
        Some(_) => Err(StatusCode::UNAUTHORIZED),
        None => Err(StatusCode::NOT_FOUND),
    }
}

fn room_in_memory(st: &AppState, room_id: &str) -> Option<Arc<Mutex<RoomState>>> {
    let rooms = st.rooms.lock().unwrap_or_else(|p| p.into_inner());
    rooms.get(room_id).map(Arc::clone)
}

/// The lock that a load of this room must hold.
fn load_lock(st: &AppState, room_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut loads = st.loads.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(lock) = loads.get(room_id).and_then(Weak::upgrade) {
        return lock;
    }
    loads.retain(|_, lock| lock.strong_count() > 0);
    let lock = Arc::default();
    loads.insert(room_id.to_owned(), Arc::downgrade(&lock));
    lock
}

async fn get_or_load_room(
    st: &Arc<AppState>,
    room_id: &str,
) -> Result<Arc<Mutex<RoomState>>, StatusCode> {
    if let Some(room) = room_in_memory(st, room_id) {
        return Ok(room);
    }
    start_idle_timer(st);
    let turn = load_lock(st, room_id).lock_owned().await;
    let (st, room_id) = (Arc::clone(st), room_id.to_owned());
    tokio::task::spawn_blocking(move || {
        // Kept here, because the load goes on when the client that asked for it leaves.
        let _turn = turn;
        match room_in_memory(&st, &room_id) {
            Some(room) => Ok(room),
            None => load_room(&st, &room_id),
        }
    })
    .await
    .unwrap_or(Err(StatusCode::INTERNAL_SERVER_ERROR))
}

/// Builds a room from its stored updates. The caller holds the room's load lock and the room is not
/// in memory, so no update can be stored for it meanwhile.
fn load_room(st: &AppState, room_id: &str) -> Result<Arc<Mutex<RoomState>>, StatusCode> {
    let rows: Vec<(i64, Vec<u8>)> = st
        .db
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .prepare("SELECT seq, update_blob FROM room_updates WHERE room_id = ?1 ORDER BY seq")
        .and_then(|mut stmt| {
            stmt.query_map([room_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let doc = LoroDoc::new();
    let mut max_seq = 0i64;
    let (mut largest, mut total) = (0usize, 0usize);
    for (seq, blob) in rows {
        #[cfg(test)]
        run_load_hook(st);
        let _ = doc.import(&blob);
        max_seq = max_seq.max(seq);
        largest = largest.max(blob.len() + ROW_COST);
        total += blob.len() + ROW_COST;
    }
    let mut rooms = st.rooms.lock().unwrap_or_else(|p| p.into_inner());
    // `delete_room` deletes the row first and then looks in `rooms`, so it finds this room or this
    // finds the row gone.
    let exists: bool = {
        let conn = st.db.lock().unwrap_or_else(|p| p.into_inner());
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM rooms WHERE room_id = ?1)",
            [room_id],
            |r| r.get(0),
        )
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    };
    if !exists {
        return Err(StatusCode::NOT_FOUND);
    }
    let (shutdown_tx, _) = watch::channel(false);
    let room = Arc::new(Mutex::new(RoomState {
        doc,
        next_seq: max_seq + 1,
        base_bytes: largest,
        tail_bytes: total - largest,
        merging: false,
        peers: HashMap::new(),
        last_used: Instant::now(),
        revoked: false,
        shutdown_tx,
    }));
    rooms.insert(room_id.to_owned(), Arc::clone(&room));
    Ok(room)
}

/// Frees idle rooms from now on, until the relay is dropped. Starts with the first load, because a
/// router can be built where no task can run yet.
fn start_idle_timer(st: &Arc<AppState>) {
    if st.idle_timer_runs.swap(true, Ordering::SeqCst) {
        return;
    }
    let every = (st.room_idle_time / 10).max(Duration::from_millis(1));
    let st = Arc::downgrade(st);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(every).await;
            let Some(st) = st.upgrade() else { break };
            free_idle_rooms(&st, st.room_idle_time);
        }
    });
}

/// Takes the rooms that nobody uses out of memory. A client that is about to join a room and a
/// running merge both hold its `Arc`, and new ones are only given out under the `rooms` lock.
fn free_idle_rooms(st: &AppState, idle_time: Duration) {
    let mut freed = Vec::new();
    {
        let mut rooms = st.rooms.lock().unwrap_or_else(|p| p.into_inner());
        let idle: Vec<String> = rooms
            .iter_mut()
            .filter_map(|(id, room)| {
                let r = Arc::get_mut(room)?
                    .get_mut()
                    .unwrap_or_else(|p| p.into_inner());
                let unused = r.peers.is_empty() && !r.merging;
                (unused && r.last_used.elapsed() >= idle_time).then(|| id.clone())
            })
            .collect();
        freed.extend(idle.iter().filter_map(|id| rooms.remove(id)));
    }
    if !freed.is_empty() {
        // A large document takes a while to drop.
        tokio::task::spawn_blocking(move || drop(freed));
    }
}

#[cfg(test)]
fn run_load_hook(st: &AppState) {
    let hook = st.while_loading.lock().unwrap().clone();
    if let Some(hook) = hook {
        hook(st);
    }
}

fn json_res(status: StatusCode, value: serde_json::Value) -> Response {
    let bytes = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let mut res = Response::new(Body::from(bytes));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    res
}

async fn healthz() -> Response {
    json_res(StatusCode::OK, json!({ "ok": true }))
}

async fn create_room(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(admin_key) = &st.admin_key {
        if bearer_token(&headers) != Some(admin_key.as_str()) {
            return json_res(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "invalid admin key" }),
            );
        }
    }
    let Ok(room_id) = random_hex(16) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Ok(share_token) = random_hex(32) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let token_hash = sha256_hex(share_token.as_bytes());
    let now = now_iso();
    {
        let conn = st.db.lock().unwrap_or_else(|p| p.into_inner());
        if conn
            .execute(
                "INSERT INTO rooms(room_id, token_hash, created_at) VALUES (?1, ?2, ?3)",
                params![room_id, token_hash, now],
            )
            .is_err()
        {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    json_res(
        StatusCode::CREATED,
        json!({
            "room_id": room_id,
            "share_token": share_token,
        }),
    )
}

async fn delete_room(
    State(st): State<Arc<AppState>>,
    Path(room_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(code) = verify_room_token(&st, &room_id, &headers) {
        return code.into_response();
    }
    let deleted = {
        let conn = st.db.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute("DELETE FROM rooms WHERE room_id = ?1", [&room_id])
    };
    match deleted {
        Ok(0) => return StatusCode::NOT_FOUND.into_response(),
        Ok(_) => {}
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
    let removed = {
        let mut rooms = st.rooms.lock().unwrap_or_else(|p| p.into_inner());
        rooms.remove(&room_id)
    };
    if let Some(room) = removed {
        let mut r = room.lock().unwrap_or_else(|p| p.into_inner());
        r.revoked = true;
        for (_, peer) in r.peers.drain() {
            let _ = peer.send(Message::Close(None));
        }
        let _ = r.shutdown_tx.send(true);
    }
    json_res(StatusCode::OK, json!({ "ok": true }))
}

async fn ws_room(
    State(st): State<Arc<AppState>>,
    Path(room_id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if let Err(code) = verify_room_token(&st, &room_id, &headers) {
        return code.into_response();
    }
    let room = match get_or_load_room(&st, &room_id).await {
        Ok(r) => r,
        Err(code) => return code.into_response(),
    };
    merge_if_due(&st, &room_id, &room);
    let conn_id = st.next_conn_id.fetch_add(1, Ordering::SeqCst);
    ws.max_message_size(st.max_ws_frame_bytes)
        .on_upgrade(move |socket| handle_socket(st, room_id, room, conn_id, socket))
}

fn export_chunked_updates(
    doc: &LoroDoc,
    from_vv: &VersionVector,
    max_payload_bytes: usize,
) -> Result<Vec<Vec<u8>>, String> {
    if max_payload_bytes == 0 {
        return Err("max_payload_bytes must be positive".into());
    }
    let doc_vv = doc.oplog_vv();
    if from_vv.includes_vv(&doc_vv) {
        return Ok(Vec::new());
    }
    let full = doc
        .export(ExportMode::updates(from_vv))
        .map_err(|e| format!("{e:?}"))?;
    if full.is_empty() {
        return Ok(Vec::new());
    }
    if full.len() <= max_payload_bytes {
        return Ok(vec![full]);
    }
    let mut ordered: Vec<(u32, IdSpan)> = Vec::new();
    for (&peer, &end_ctr) in doc_vv.iter() {
        let mut ctr = from_vv.get(&peer).copied().unwrap_or(0);
        while ctr < end_ctr {
            if let Some(meta) = doc.get_change(ID::new(peer, ctr)) {
                let change_start = meta.id.counter;
                let change_end = change_start.saturating_add(meta.len as i32);
                let span_end = change_end.min(end_ctr);
                if span_end <= ctr {
                    let next = ctr.saturating_add(1).min(end_ctr);
                    ordered.push((meta.lamport, IdSpan::new(peer, ctr, next)));
                    ctr = next;
                } else {
                    let offset = (ctr - change_start).max(0) as u32;
                    let span_lamport = meta.lamport.saturating_add(offset);
                    ordered.push((span_lamport, IdSpan::new(peer, ctr, span_end)));
                    ctr = span_end;
                }
            } else {
                ordered.push((u32::MAX, IdSpan::new(peer, ctr, end_ctr)));
                break;
            }
        }
    }
    ordered.sort_by_key(|(lamport, span)| (*lamport, span.peer, span.counter.start));
    let spans: Vec<IdSpan> = ordered.into_iter().map(|(_, s)| s).collect();
    let mut out = Vec::new();
    emit_spans(doc, &spans, max_payload_bytes, &mut out)?;
    Ok(out)
}

fn emit_spans(
    doc: &LoroDoc,
    spans: &[IdSpan],
    max_payload_bytes: usize,
    out: &mut Vec<Vec<u8>>,
) -> Result<(), String> {
    if spans.is_empty() {
        return Ok(());
    }
    let bytes = doc
        .export(ExportMode::updates_in_range(spans))
        .map_err(|e| format!("{e:?}"))?;
    if bytes.len() <= max_payload_bytes {
        if !bytes.is_empty() {
            out.push(bytes);
        }
        return Ok(());
    }
    if spans.len() > 1 {
        let mid = spans.len() / 2;
        emit_spans(doc, &spans[..mid], max_payload_bytes, out)?;
        emit_spans(doc, &spans[mid..], max_payload_bytes, out)?;
        return Ok(());
    }
    let span = spans[0];
    let len = span.counter.end - span.counter.start;
    if len <= 1 {
        return Err(format!(
            "indivisible update of {} bytes exceeds frame payload limit of {} bytes",
            bytes.len(),
            max_payload_bytes
        ));
    }
    let mid = span.counter.start + len / 2;
    emit_spans(
        doc,
        &[IdSpan::new(span.peer, span.counter.start, mid)],
        max_payload_bytes,
        out,
    )?;
    emit_spans(
        doc,
        &[IdSpan::new(span.peer, mid, span.counter.end)],
        max_payload_bytes,
        out,
    )?;
    Ok(())
}

async fn handle_socket(
    st: Arc<AppState>,
    room_id: String,
    room: Arc<Mutex<RoomState>>,
    conn_id: u64,
    socket: WebSocket,
) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let shutdown_rx = {
        let mut r = room.lock().unwrap_or_else(|p| p.into_inner());
        if r.revoked {
            None
        } else {
            r.peers.insert(conn_id, tx.clone());
            Some(r.subscribe_shutdown())
        }
    };
    let Some(mut shutdown_rx) = shutdown_rx else {
        let _ = sink.send(Message::Close(None)).await;
        let _ = sink.close().await;
        return;
    };

    let mut writer_shutdown = shutdown_rx.clone();
    let mut writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    let Some(msg) = msg else { break; };
                    let is_close = matches!(msg, Message::Close(_));
                    if sink.send(msg).await.is_err() || is_close {
                        break;
                    }
                }
                res = writer_shutdown.changed() => {
                    if res.is_err() || *writer_shutdown.borrow() {
                        let _ = sink.send(Message::Close(None)).await;
                        break;
                    }
                }
            }
        }
    });

    loop {
        tokio::select! {
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            next = stream.next() => {
                let Some(Ok(msg)) = next else { break; };
                match msg {
            Message::Binary(data) => {
                if data.is_empty() {
                    continue;
                }
                let tag = data[0];
                let payload = &data[1..];
                match tag {
                    TAG_VV => {
                        let peer_vv = VersionVector::decode(payload).unwrap_or_default();
                        let max_payload = st.max_ws_frame_bytes.saturating_sub(1);
                        let (relay_vv, chunks) = {
                            let r = room.lock().unwrap_or_else(|p| p.into_inner());
                            let relay_vv = r.doc.oplog_vv().encode();
                            let chunks = match export_chunked_updates(&r.doc, &peer_vv, max_payload)
                            {
                                Ok(c) => c,
                                Err(e) => {
                                    eprintln!(
                                        "relay: cannot chunk catch-up updates in room {room_id}: {e}"
                                    );
                                    Vec::new()
                                }
                            };
                            (relay_vv, chunks)
                        };
                        let mut vv_frame = Vec::with_capacity(1 + relay_vv.len());
                        vv_frame.push(TAG_VV);
                        vv_frame.extend_from_slice(&relay_vv);
                        let _ = tx.send(Message::Binary(Bytes::from(vv_frame)));
                        for chunk in chunks {
                            let mut upd_frame = Vec::with_capacity(1 + chunk.len());
                            upd_frame.push(TAG_UPDATE);
                            upd_frame.extend_from_slice(&chunk);
                            let _ = tx.send(Message::Binary(Bytes::from(upd_frame)));
                        }
                    }
                    TAG_UPDATE => {
                        if payload.is_empty() {
                            continue;
                        }
                        // Validate Loro binary frame before persisting so corrupt bytes never
                        // consume a sequence number or pollute `room_updates`.
                        let probe = LoroDoc::new();
                        if probe.import(payload).is_err() {
                            continue;
                        }
                        let (recipients, due) = {
                            let mut r = room.lock().unwrap_or_else(|p| p.into_inner());
                            if r.revoked {
                                break;
                            }
                            let seq = r.next_seq;
                            let persisted = {
                                let conn = st.db.lock().unwrap_or_else(|p| p.into_inner());
                                conn.execute(
                                    "INSERT INTO room_updates
                                       (room_id, seq, peer_id, update_blob, created_at)
                                     VALUES (?1, ?2, ?3, ?4, ?5)",
                                    params![room_id, seq, conn_id as i64, payload, now_iso()],
                                )
                            };
                            if persisted.is_err() {
                                continue;
                            }
                            r.next_seq += 1;
                            r.tail_bytes += payload.len() + ROW_COST;
                            if r.doc.import(payload).is_err() {
                                continue;
                            }
                            let recipients = r
                                .peers
                                .iter()
                                .filter(|(&id, _)| id != conn_id)
                                .map(|(_, s)| s.clone())
                                .collect::<Vec<_>>();
                            (recipients, r.needs_merge())
                        };
                        let frame = Message::Binary(data);
                        for peer in recipients {
                            let _ = peer.send(frame.clone());
                        }
                        if due {
                            merge_if_due(&st, &room_id, &room);
                        }
                    }
                    TAG_EPHEMERAL => {
                        if payload.is_empty() {
                            continue;
                        }
                        if payload.len() > MAX_EPHEMERAL_BYTES {
                            eprintln!(
                                "relay: dropped oversized ephemeral frame ({} bytes) in room {room_id}",
                                payload.len()
                            );
                            continue;
                        }
                        fan_out(&room, conn_id, &Message::Binary(data));
                    }
                    TAG_ASSET_NOTIFY => {
                        let Ok(notify) = AssetNotify::decode(payload) else {
                            eprintln!("relay: dropped malformed asset notify in room {room_id}");
                            continue;
                        };
                        if !blob_exists(&st, &room_id, &notify.hash_hex()) {
                            eprintln!(
                                "relay: dropped asset notify for unknown blob in room {room_id}"
                            );
                            continue;
                        }
                        fan_out(&room, conn_id, &Message::Binary(data));
                    }
                    _ => {}
                }
            }
            Message::Text(text) => {
                // Ephemeral presence JSON frames: relay to other connected peers without persisting.
                let recipients: Vec<mpsc::UnboundedSender<Message>> = {
                    let r = room.lock().unwrap_or_else(|p| p.into_inner());
                    r.peers
                        .iter()
                        .filter(|(&id, _)| id != conn_id)
                        .map(|(_, s)| s.clone())
                        .collect()
                };
                let frame = Message::Text(text);
                for peer in recipients {
                    let _ = peer.send(frame.clone());
                }
            }
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => {}
                }
            }
        }
    }

    {
        let mut r = room.lock().unwrap_or_else(|p| p.into_inner());
        r.peers.remove(&conn_id);
        r.last_used = Instant::now();
    }
    drop(tx);
    if tokio::time::timeout(std::time::Duration::from_millis(200), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
}

/// Sends `frame` to every peer of the room except `from`. Never touches persisted state.
fn fan_out(room: &Mutex<RoomState>, from: u64, frame: &Message) {
    let recipients: Vec<mpsc::UnboundedSender<Message>> = {
        let r = room.lock().unwrap_or_else(|p| p.into_inner());
        r.peers
            .iter()
            .filter(|(&id, _)| id != from)
            .map(|(_, s)| s.clone())
            .collect()
    };
    for peer in recipients {
        let _ = peer.send(frame.clone());
    }
}

fn blob_exists(st: &AppState, room_id: &str, sha_hex: &str) -> bool {
    let conn = st.db.lock().unwrap_or_else(|p| p.into_inner());
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM room_blobs WHERE room_id = ?1 AND sha256 = ?2)",
        params![room_id, sha_hex],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

async fn put_blob(
    State(st): State<Arc<AppState>>,
    Path((room_id, sha256)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(code) = verify_room_token(&st, &room_id, &headers) {
        return code.into_response();
    }
    let sha = sha256.to_ascii_lowercase();
    if !is_sha256_hex(&sha) {
        return json_res(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid sha256" }),
        );
    }
    if body.is_empty() || body.len() > MAX_BLOB_BYTES {
        return json_res(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "blob size out of range (1B..50MB)" }),
        );
    }
    if sha256_hex(&body) != sha {
        return json_res(
            StatusCode::BAD_REQUEST,
            json!({ "error": "sha256 digest mismatch" }),
        );
    }
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or(s).trim())
        .filter(|m| matches!(*m, "image/png" | "image/jpeg" | "image/webp" | "image/gif"))
        .unwrap_or("application/octet-stream");

    let conn = st.db.lock().unwrap_or_else(|p| p.into_inner());
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM room_blobs WHERE room_id = ?1 AND sha256 = ?2)",
            params![room_id, sha],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if !exists {
        let used: i64 = conn
            .query_row(
                "SELECT coalesce(sum(byte_size), 0) FROM room_blobs WHERE room_id = ?1",
                [&room_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if used + body.len() as i64 > st.blob_quota {
            return json_res(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": "room blob quota exceeded" }),
            );
        }
        if conn
            .execute(
                "INSERT OR IGNORE INTO room_blobs(room_id, sha256, mime, byte_size, data, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![room_id, sha, mime, body.len() as i64, body.as_ref(), now_iso()],
            )
            .is_err()
        {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    json_res(
        StatusCode::OK,
        json!({ "sha256": sha, "byte_size": body.len() }),
    )
}

/// Whether the room has a file, without reading it.
async fn head_blob(
    State(st): State<Arc<AppState>>,
    Path((room_id, sha256)): Path<(String, String)>,
    headers: HeaderMap,
) -> StatusCode {
    if let Err(code) = verify_room_token(&st, &room_id, &headers) {
        return code;
    }
    if blob_exists(&st, &room_id, &sha256.to_ascii_lowercase()) {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    }
}

async fn get_blob(
    State(st): State<Arc<AppState>>,
    Path((room_id, sha256)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(code) = verify_room_token(&st, &room_id, &headers) {
        return code.into_response();
    }
    let sha = sha256.to_ascii_lowercase();
    if !is_sha256_hex(&sha) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let row: Option<(String, Vec<u8>)> = {
        let conn = st.db.lock().unwrap_or_else(|p| p.into_inner());
        conn.query_row(
            "SELECT mime, data FROM room_blobs WHERE room_id = ?1 AND sha256 = ?2",
            params![room_id, sha],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
    };
    let Some((mime, data)) = row else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut res = Response::new(Body::from(data));
    if let Ok(ct) = HeaderValue::from_str(&mime) {
        res.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    res
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    #[test]
    fn a_room_deleted_during_its_merge_stays_deleted() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE room_updates (room_id TEXT, seq INTEGER, peer_id INTEGER,
             update_blob BLOB, created_at TEXT, PRIMARY KEY (room_id, seq))",
        )
        .unwrap();
        let doc = LoroDoc::new();
        for seq in 1..=3 {
            let before = doc.oplog_vv();
            doc.get_text("t").insert(0, "a").unwrap();
            doc.commit();
            let update = doc.export(ExportMode::updates(&before)).unwrap();
            conn.execute(
                "INSERT INTO room_updates VALUES ('r', ?1, 7, ?2, '')",
                params![seq, update],
            )
            .unwrap();
        }
        let db = Mutex::new(conn);
        let count = || -> i64 {
            db.lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM room_updates", [], |r| r.get(0))
                .unwrap()
        };
        let merge = plan_merge(&db, "r").unwrap().unwrap();
        assert_eq!(merge.seqs, [1, 2, 3]);

        // One update gone: the others stay.
        db.lock()
            .unwrap()
            .execute("DELETE FROM room_updates WHERE seq = 3", [])
            .unwrap();
        assert!(!store_merge(&db, "r", &merge).unwrap());
        assert_eq!(count(), 2);

        let merge = plan_merge(&db, "r").unwrap().unwrap();
        db.lock()
            .unwrap()
            .execute("DELETE FROM room_updates", [])
            .unwrap();
        assert!(!store_merge(&db, "r", &merge).unwrap());
        assert_eq!(count(), 0);
    }
}

#[cfg(test)]
mod idle_room_tests {
    use super::*;
    use std::sync::{atomic::AtomicUsize, mpsc as std_mpsc};

    /// A relay with the room `r`, which has three stored updates.
    fn relay(idle: Duration) -> (cboard_testdir::TempDir, Arc<AppState>) {
        let tmp = cboard_testdir::tempdir().unwrap();
        let cfg = RelayConfig {
            db_path: tmp.path().join("relay.db"),
            admin_key: None,
        };
        let st = new_state(cfg, ROOM_BLOB_QUOTA_BYTES, MAX_WS_FRAME_BYTES, idle).unwrap();
        {
            let db = st.db.lock().unwrap();
            db.execute("INSERT INTO rooms VALUES ('r', '', '')", [])
                .unwrap();
            let doc = LoroDoc::new();
            for seq in 1..=3 {
                let before = doc.oplog_vv();
                doc.get_text("t").insert(0, "a").unwrap();
                doc.commit();
                let update = doc.export(ExportMode::updates(&before)).unwrap();
                db.execute(
                    "INSERT INTO room_updates VALUES ('r', ?1, 7, ?2, '')",
                    params![seq, update],
                )
                .unwrap();
            }
        }
        (tmp, st)
    }

    fn on_load(st: &AppState, hook: impl Fn(&AppState) + Send + Sync + 'static) {
        *st.while_loading.lock().unwrap() = Some(Arc::new(hook));
    }

    fn in_memory(st: &AppState) -> usize {
        st.rooms.lock().unwrap().len()
    }

    const LONG: Duration = Duration::from_secs(3600);

    #[tokio::test]
    async fn a_room_is_freed_only_when_nobody_can_use_it() {
        // The timer of this relay never comes; the test frees rooms itself.
        let (_tmp, st) = relay(LONG);
        let room = get_or_load_room(&st, "r").await.unwrap();
        drop(room);
        free_idle_rooms(&st, LONG);
        assert_eq!(in_memory(&st), 1, "not idle for long enough");

        // A client has the room, but is not one of its peers yet.
        let room = get_or_load_room(&st, "r").await.unwrap();
        free_idle_rooms(&st, Duration::ZERO);
        let again = get_or_load_room(&st, "r").await.unwrap();
        assert!(Arc::ptr_eq(&room, &again));

        let (tx, _rx) = mpsc::unbounded_channel();
        room.lock().unwrap().peers.insert(1, tx);
        drop((room, again));
        free_idle_rooms(&st, Duration::ZERO);
        assert_eq!(in_memory(&st), 1, "a peer is connected");

        let room = get_or_load_room(&st, "r").await.unwrap();
        room.lock().unwrap().peers.clear();
        drop(room);
        free_idle_rooms(&st, Duration::ZERO);
        assert_eq!(in_memory(&st), 0);

        let room = get_or_load_room(&st, "r").await.unwrap();
        let r = room.lock().unwrap();
        assert_eq!(r.doc.get_text("t").to_string(), "aaa");
        assert_eq!(r.next_seq, 4);
    }

    #[tokio::test]
    async fn the_database_is_free_while_a_room_loads() {
        let (_tmp, st) = relay(LONG);
        let (free, busy) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (f, b) = (Arc::clone(&free), Arc::clone(&busy));
        on_load(&st, move |st| {
            let seen = if st.db.try_lock().is_ok() { &f } else { &b };
            seen.fetch_add(1, Ordering::SeqCst);
        });
        get_or_load_room(&st, "r").await.unwrap();
        assert_eq!(busy.load(Ordering::SeqCst), 0);
        assert_eq!(free.load(Ordering::SeqCst), 3);
    }

    /// The first client gives up while its room loads. The next one must wait for that load: with
    /// two at once, the slower one could bring back a document without the newest updates.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_room_loads_once_even_when_the_first_client_leaves() {
        let (_tmp, st) = relay(LONG);
        let (started_tx, started) = std_mpsc::channel();
        let (go, wait) = std_mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let imports = Arc::new(AtomicUsize::new(0));
        let n = Arc::clone(&imports);
        on_load(&st, move |_| {
            if n.fetch_add(1, Ordering::SeqCst) == 0 {
                started_tx.send(()).unwrap();
                let _ = wait.lock().unwrap().recv();
            }
        });
        let load = |st: &Arc<AppState>| {
            let st = Arc::clone(st);
            tokio::spawn(async move { get_or_load_room(&st, "r").await })
        };
        let first = load(&st);
        tokio::task::spawn_blocking(move || started.recv().unwrap())
            .await
            .unwrap();
        first.abort();
        let others = [load(&st), load(&st), load(&st)];
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(imports.load(Ordering::SeqCst), 1);
        go.send(()).unwrap();

        let mut rooms = Vec::new();
        for other in others {
            rooms.push(other.await.unwrap().unwrap());
        }
        assert!(rooms.iter().all(|r| Arc::ptr_eq(r, &rooms[0])));
        assert_eq!(imports.load(Ordering::SeqCst), 3, "one load of three rows");
    }

    #[tokio::test]
    async fn a_room_deleted_while_it_loads_stays_deleted() {
        let (_tmp, st) = relay(LONG);
        on_load(&st, |st| {
            let db = st.db.try_lock().expect("the database is free");
            db.execute("DELETE FROM rooms WHERE room_id = 'r'", [])
                .unwrap();
        });
        let loaded = get_or_load_room(&st, "r").await;
        assert_eq!(loaded.err(), Some(StatusCode::NOT_FOUND));
        assert_eq!(in_memory(&st), 0);
    }

    #[tokio::test]
    async fn the_timer_frees_rooms_and_ends_with_the_relay() {
        let (_tmp, st) = relay(Duration::from_millis(1));
        get_or_load_room(&st, "r").await.unwrap();
        for _ in 0..1000 {
            if in_memory(&st) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(in_memory(&st), 0);

        let weak = Arc::downgrade(&st);
        drop(st);
        for _ in 0..1000 {
            if weak.strong_count() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("something still holds the relay");
    }
}
