//! Board sync over WebSocket (packages/board-sync/src/index.ts), `/ws/boards/:board_id`, protocol v1.
//!
//! Per connection three tasks: a reader (frame rate bucket, pending-frame cap, heartbeat), a worker
//! that handles frames one at a time (plus the permission poll and the hello timeout), and a
//! writer that drains the outbound queue. Per board a room whose async mutex is the Node "board
//! chain": snapshots, writes and delta fan-out run under it, so deltas follow commit order and an
//! ack never runs ahead of the deltas its socket was sent. Agents never get a socket.

use crate::{
    app::{blocking, AppState, Identity},
    csrf::same_site,
    errors::{ApiError, ApiResult},
};
use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        FromRequestParts,
    },
    http::{header, request::Parts, HeaderMap, Response},
};
use cboard_core::{
    board::{
        close, parse_client_message, ClientMessage, Mode, WireElement, MAX_MESSAGE_BYTES,
        PROTOCOL_VERSION, WS_PATH_PREFIX,
    },
    ids::Id,
    policy::Surface,
};
use cboard_storage::boards::{self, ApplyResult, ElementSet};
use futures_util::{
    stream::{SplitSink, SplitStream},
    SinkExt, StreamExt,
};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, Mutex as AsyncMutex, Notify},
    task::JoinHandle,
    time::MissedTickBehavior,
};

/// A token bucket: `per_second` refill, at most `burst` tokens.
#[derive(Debug, Clone, Copy)]
pub struct Rate {
    pub per_second: f64,
    pub burst: f64,
}

/// Board sync defaults (index.ts header); tests shorten the timers.
#[derive(Debug, Clone)]
pub struct SyncOptions {
    pub hello_timeout: Duration,
    /// Idle sockets re-read their permission this often (expired sessions close 4401).
    pub permission_poll: Duration,
    /// Presence is coalesced per board to one broadcast per interval.
    pub presence_interval: Duration,
    /// Protocol ping; a socket that missed the previous pong is dropped.
    pub heartbeat: Duration,
    /// Ops batches over this rate are acked with every element `rate_limited`, no database work.
    pub ops_rate: Rate,
    /// Frames of any type over this rate close the socket 4429.
    pub message_rate: Rate,
    /// Frames waiting per socket; more close it 4429 `queue_full`.
    pub max_pending: usize,
    /// Unsent bytes per socket; more close it 1013 (the client resyncs by lastSeq).
    pub max_buffered_bytes: usize,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            hello_timeout: Duration::from_secs(10),
            permission_poll: Duration::from_secs(2),
            presence_interval: Duration::from_millis(50),
            heartbeat: Duration::from_secs(30),
            ops_rate: Rate {
                per_second: 30.0,
                burst: 60.0,
            },
            message_rate: Rate {
                per_second: 120.0,
                burst: 240.0,
            },
            max_pending: 32,
            max_buffered_bytes: 8 * 1024 * 1024,
        }
    }
}

pub(crate) struct Bucket {
    rate: Rate,
    tokens: f64,
    last: Instant,
}

impl Bucket {
    pub(crate) fn new(rate: Rate) -> Self {
        Self {
            rate,
            tokens: rate.burst,
            last: Instant::now(),
        }
    }

    pub(crate) fn take(&mut self) -> bool {
        let now = Instant::now();
        let refill = now.duration_since(self.last).as_secs_f64() * self.rate.per_second;
        self.tokens = (self.tokens + refill).min(self.rate.burst);
        self.last = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

/// Open rooms by board id (lowercase).
pub struct Hub {
    rooms: Mutex<HashMap<String, Arc<Room>>>,
    pub(crate) opts: SyncOptions,
}

impl Hub {
    pub fn new(opts: SyncOptions) -> Self {
        Self {
            rooms: Mutex::new(HashMap::new()),
            opts,
        }
    }

    fn join(&self, key: &str, c: &Arc<Conn>) -> Arc<Room> {
        let mut rooms = lock(&self.rooms);
        let room = rooms
            .entry(key.to_owned())
            .or_insert_with(|| {
                Arc::new(Room {
                    key: key.to_owned(),
                    chain: AsyncMutex::new(None),
                    conns: Mutex::new(Vec::new()),
                    presence_scheduled: AtomicBool::new(false),
                })
            })
            .clone();
        lock(&room.conns).push(Arc::clone(c));
        room
    }

    /// Removes the socket; drops the room once it has none. True when other sockets remain.
    fn leave(&self, room: &Arc<Room>, c: &Conn) -> bool {
        let mut rooms = lock(&self.rooms);
        let mut conns = lock(&room.conns);
        conns.retain(|x| x.id != c.id);
        if conns.is_empty() {
            if rooms.get(&room.key).is_some_and(|r| Arc::ptr_eq(r, room)) {
                rooms.remove(&room.key);
            }
            return false;
        }
        true
    }

    fn room(&self, key: &str) -> Option<Arc<Room>> {
        lock(&self.rooms).get(key).cloned()
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

struct Room {
    key: String,
    /// The board chain; holds the highest seq fanned out (None until read from the database).
    chain: AsyncMutex<Option<i64>>,
    conns: Mutex<Vec<Arc<Conn>>>,
    presence_scheduled: AtomicBool,
}

pub(crate) enum Out {
    Text(String),
    /// Scene sockets only (`scene_ws`): one ephemeral frame.
    Binary(Bytes),
    Ping,
    Close(u16, &'static str),
}

struct ConnState {
    surface: Surface,
    mode: Option<Mode>,
    presence: Option<Value>,
    room: Option<Arc<Room>>,
}

struct Conn {
    id: String,
    /// The id as sent in the path (echoed in the snapshot) and its lowercase database key.
    board_id: String,
    key: String,
    user_id: Option<String>,
    /// Session expiry in ms since the epoch; None for anonymous readers.
    expires_at_ms: Option<i64>,
    state: Mutex<ConnState>,
    helloed: AtomicBool,
    /// True once the hello snapshot was sent; deltas and presence go to ready sockets only.
    ready: AtomicBool,
    closing: AtomicBool,
    closed: Notify,
    /// Bumped by every permission decision made while handling a frame; a background check that
    /// started at an older value is stale and its result is dropped.
    perm_gen: AtomicU64,
    out: mpsc::UnboundedSender<Out>,
    buffered: Arc<AtomicUsize>,
    max_buffered: usize,
}

impl Conn {
    fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    fn mode(&self) -> Option<Mode> {
        lock(&self.state).mode
    }

    fn send(&self, msg: &Value) {
        if self.is_closing() {
            return;
        }
        if self.buffered.load(Ordering::SeqCst) > self.max_buffered {
            self.close(close::SLOW_CONSUMER, "slow_consumer");
            return;
        }
        let text = msg.to_string();
        self.buffered.fetch_add(text.len(), Ordering::SeqCst);
        let _ = self.out.send(Out::Text(text));
    }

    fn close(&self, code: u16, reason: &'static str) {
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.out.send(Out::Close(code, reason));
        self.closed.notify_one();
    }
}

fn mode_str(m: Mode) -> &'static str {
    m.as_str()
}

/// Upgrades `GET /ws/boards/:board_id`. The upgrade is always accepted; refusals close the socket
/// with a code (browsers hide upgrade status codes). A plain HTTP request is the reserved 404.
pub(crate) async fn upgrade(st: &Arc<AppState>, mut parts: Parts) -> Response<Body> {
    let raw = parts.uri.path()[WS_PATH_PREFIX.len()..].to_owned();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(_) => return ApiError::not_found("no such route").into_response(),
    };
    // An undecodable id never matches a board.
    let board_id = percent_encoding::percent_decode_str(&raw)
        .decode_utf8()
        .map(|s| s.into_owned())
        .unwrap_or_default();
    let st = Arc::clone(st);
    let headers = parts.headers;
    // Frames above MAX_MESSAGE_BYTES close 4413 in the worker; the transport cap is a backstop.
    ws.max_message_size(MAX_MESSAGE_BYTES * 4)
        .max_frame_size(MAX_MESSAGE_BYTES * 4)
        .on_upgrade(move |socket| run(st, socket, headers, board_id))
}

async fn run(st: Arc<AppState>, socket: WebSocket, headers: HeaderMap, board_id: String) {
    let opts = st.boards.opts.clone();
    let who = st.identify(&headers);
    let (user_id, expires_at_ms) = match &who {
        Identity::Human(c) => (Some(c.principal_id.clone()), Some(c.expires_at * 1000)),
        _ => (None, None),
    };
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let buffered = Arc::new(AtomicUsize::new(0));
    let c = Arc::new(Conn {
        id: Id::new_v7().to_string(),
        key: board_id.to_ascii_lowercase(),
        board_id,
        user_id,
        expires_at_ms,
        state: Mutex::new(ConnState {
            surface: Surface::Human,
            mode: None,
            presence: None,
            room: None,
        }),
        helloed: AtomicBool::new(false),
        ready: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        closed: Notify::new(),
        perm_gen: AtomicU64::new(0),
        out: out_tx,
        buffered: Arc::clone(&buffered),
        max_buffered: opts.max_buffered_bytes,
    });
    let (sink, stream) = socket.split();
    let writer = tokio::spawn(write_loop(sink, out_rx, buffered));
    // Agents (bearer tokens) never get a socket; they write AI boards over MCP.
    let refused = if headers.contains_key(header::AUTHORIZATION) {
        Some((close::FORBIDDEN, "agent"))
    } else if !same_site(&headers, true, &st.allowed_origins) {
        Some((close::FORBIDDEN, "origin"))
    } else if matches!(who, Identity::Invalid) {
        Some((close::UNAUTHENTICATED, "session"))
    } else {
        None
    };
    let (work_tx, work_rx) = mpsc::unbounded_channel();
    let pending = Arc::new(AtomicUsize::new(0));
    let worker = match refused {
        Some((code, reason)) => {
            c.close(code, reason);
            None
        }
        None => Some(tokio::spawn(work_loop(
            Arc::clone(&st),
            Arc::clone(&c),
            work_rx,
            Arc::clone(&pending),
        ))),
    };
    read_loop(&c, &opts, stream, work_tx, pending).await;
    c.close(1000, "");
    if let Some(w) = worker {
        let _ = w.await;
    }
    let room = lock(&c.state).room.take();
    if let Some(room) = room {
        let had_presence = lock(&c.state).presence.is_some();
        if st.boards.leave(&room, &c) && had_presence {
            schedule_presence(&room, opts.presence_interval);
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
}

pub(crate) async fn write_loop(
    mut sink: SplitSink<WebSocket, Message>,
    mut rx: mpsc::UnboundedReceiver<Out>,
    buffered: Arc<AtomicUsize>,
) {
    while let Some(o) = rx.recv().await {
        let sent = match o {
            Out::Text(t) => {
                let n = t.len();
                let r = sink.send(Message::Text(t.into())).await;
                buffered.fetch_sub(n, Ordering::SeqCst);
                r
            }
            Out::Binary(b) => {
                let n = b.len();
                let r = sink.send(Message::Binary(b)).await;
                buffered.fetch_sub(n, Ordering::SeqCst);
                r
            }
            Out::Ping => sink.send(Message::Ping(Bytes::new())).await,
            Out::Close(code, reason) => {
                let frame = CloseFrame {
                    code,
                    reason: reason.into(),
                };
                let _ = sink.send(Message::Close(Some(frame))).await;
                break;
            }
        };
        if sent.is_err() {
            break;
        }
    }
}

enum Frame {
    Text(String),
    Binary,
}

/// Reads frames until the socket ends: the frame rate bucket and the pending cap apply here, so a
/// flood is refused while the worker is busy; a closing socket waits at most 2 s for the peer.
async fn read_loop(
    c: &Conn,
    opts: &SyncOptions,
    mut stream: SplitStream<WebSocket>,
    work: mpsc::UnboundedSender<Frame>,
    pending: Arc<AtomicUsize>,
) {
    let mut messages = Bucket::new(opts.message_rate);
    let mut heartbeat =
        tokio::time::interval_at(tokio::time::Instant::now() + opts.heartbeat, opts.heartbeat);
    let mut alive = true;
    let close_wait = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(close_wait);
    let mut armed = false;
    loop {
        tokio::select! {
            m = stream.next() => {
                let frame = match m {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Pong(_))) => { alive = true; continue; }
                    Some(Ok(Message::Ping(_))) => continue,
                    Some(Ok(Message::Text(t))) => Frame::Text(t.as_str().to_owned()),
                    Some(Ok(Message::Binary(_))) => Frame::Binary,
                };
                if c.is_closing() {
                    continue;
                }
                if !messages.take() {
                    c.close(close::RATE_LIMITED, "rate_limited");
                    continue;
                }
                if pending.load(Ordering::SeqCst) >= opts.max_pending {
                    c.close(close::RATE_LIMITED, "queue_full");
                    continue;
                }
                pending.fetch_add(1, Ordering::SeqCst);
                if work.send(frame).is_err() {
                    pending.fetch_sub(1, Ordering::SeqCst);
                }
            }
            _ = heartbeat.tick() => {
                if !alive {
                    break;
                }
                alive = false;
                let _ = c.out.send(Out::Ping);
            }
            _ = c.closed.notified(), if !armed => {
                armed = true;
                close_wait.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(2));
            }
            _ = &mut close_wait, if armed => break,
        }
    }
}

async fn work_loop(
    st: Arc<AppState>,
    c: Arc<Conn>,
    mut rx: mpsc::UnboundedReceiver<Frame>,
    pending: Arc<AtomicUsize>,
) {
    let opts = st.boards.opts.clone();
    // Runs first: frames that arrive meanwhile wait for the decision.
    let room = match join(&st, &c).await {
        Ok(Some(room)) => room,
        Ok(None) => return,
        Err(e) => return internal(&c, e),
    };
    let mut ops = Bucket::new(opts.ops_rate);
    let mut poll = tokio::time::interval_at(
        tokio::time::Instant::now() + opts.permission_poll,
        opts.permission_poll,
    );
    // A check slower than the interval must not be followed straight away by another (#307).
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The permission check in flight, with the `perm_gen` it started at. It runs on the blocking
    // pool and is polled as its own branch, so frames (the hello among them) never wait on it.
    let mut check: Option<(u64, JoinHandle<ApiResult<Option<Mode>>>)> = None;
    let hello = tokio::time::sleep(opts.hello_timeout);
    tokio::pin!(hello);
    let mut hello_due = true;
    loop {
        tokio::select! {
            // Checks and revocation come first, so a frame flood cannot starve them; frames come
            // before the hello timer, so a hello already queued is handled, not timed out (#307).
            biased;
            // The guard runs before the future is built, so the unwrap never sees None.
            r = async { (&mut check.as_mut().unwrap().1).await }, if check.is_some() => {
                let started = check.take().map_or(0, |(g, _)| g);
                finish_check(&c, started, r.map_err(ApiError::internal).and_then(|r| r));
            }
            _ = poll.tick() => {
                // Expiry first: it needs no database read, so it closes even while a check runs.
                if c.is_closing() || session_expired(&st, &c) || c.mode().is_none() || check.is_some() {
                    continue;
                }
                let (st, key, user) = (Arc::clone(&st), c.key.clone(), c.user_id.clone());
                let started = c.perm_gen.load(Ordering::SeqCst);
                check = Some((
                    started,
                    tokio::task::spawn_blocking(move || board_mode_sync(&st, &key, user.as_deref())),
                ));
            }
            f = rx.recv() => {
                let Some(f) = f else { break };
                let r = handle_frame(&st, &c, &room, &mut ops, f).await;
                pending.fetch_sub(1, Ordering::SeqCst);
                if let Err(e) = r {
                    internal(&c, e);
                }
            }
            _ = &mut hello, if hello_due => {
                hello_due = false;
                if !c.is_ready() {
                    c.close(close::HELLO_TIMEOUT, "hello_timeout");
                }
            }
        }
        if c.is_closing() {
            break;
        }
    }
    // Cancels a check still queued on the blocking pool; one already running cannot be stopped, so
    // it finishes on its own (it owns its Arc<AppState>) and its result is dropped.
    if let Some((_, h)) = check {
        h.abort();
    }
}

fn internal(c: &Conn, e: ApiError) {
    eprintln!(
        "cboard: board-sync internal error on {}: {}",
        c.board_id, e.message
    );
    c.close(close::INTERNAL, "internal_error");
}

/// Reads on a fresh read-only connection inside one transaction (a consistent seq and rows).
async fn read<T: Send + 'static>(
    st: &Arc<AppState>,
    f: impl FnOnce(&rusqlite::Connection) -> Result<T, cboard_storage::DbError> + Send + 'static,
) -> ApiResult<T> {
    blocking(st, move |s| {
        s.read(|conn| {
            conn.execute_batch("BEGIN")?;
            let r = f(conn);
            let _ = conn.execute_batch("COMMIT");
            Ok(r?)
        })
    })
    .await
}

async fn join(st: &Arc<AppState>, c: &Arc<Conn>) -> ApiResult<Option<Arc<Room>>> {
    let (key, user) = (c.key.clone(), c.user_id.clone());
    let access = read(st, move |conn| {
        boards::board_access(conn, &key, user.as_deref())
    })
    .await?;
    let Some((surface, mode)) = access.and_then(|a| a.mode.map(|m| (a.surface, m))) else {
        let code = if c.user_id.is_none() {
            close::UNAUTHENTICATED
        } else {
            close::BOARD_NOT_FOUND
        };
        c.close(code, "no_access");
        return Ok(None);
    };
    if c.is_closing() {
        return Ok(None);
    }
    let room = st.boards.join(&c.key, c);
    let mut s = lock(&c.state);
    s.surface = surface;
    s.mode = Some(mode);
    s.room = Some(Arc::clone(&room));
    Ok(Some(room))
}

fn session_expired(st: &AppState, c: &Conn) -> bool {
    match c.expires_at_ms {
        Some(exp) if st.now().unix_ms() >= exp => {
            c.close(close::UNAUTHENTICATED, "session_expired");
            true
        }
        _ => false,
    }
}

/// Applies a permission decision: revoke (close 4403) or push `perm` on a change.
fn apply_mode(c: &Conn, mode: Option<Mode>) -> bool {
    let Some(mode) = mode else {
        c.close(close::FORBIDDEN, "permission_revoked");
        return false;
    };
    let changed = {
        let mut s = lock(&c.state);
        let changed = s.mode != Some(mode);
        s.mode = Some(mode);
        changed
    };
    if changed && c.is_ready() {
        c.send(&json!({"type": "perm", "mode": mode_str(mode)}));
    }
    true
}

/// Applies a background check's result, unless the socket is closing or a newer decision made
/// while handling a frame replaced it (then it is dropped, Ok or Err).
fn finish_check(c: &Conn, started: u64, r: ApiResult<Option<Mode>>) {
    if c.is_closing() || c.perm_gen.load(Ordering::SeqCst) != started {
        return;
    }
    match r {
        Ok(mode) => {
            apply_mode(c, mode);
        }
        Err(e) => internal(c, e),
    }
}

/// `apply_mode` for a decision made while handling a frame: it makes any background check
/// started earlier stale, so that check's older result cannot overwrite this one.
fn apply_mode_inline(c: &Conn, mode: Option<Mode>) -> bool {
    c.perm_gen.fetch_add(1, Ordering::SeqCst);
    apply_mode(c, mode)
}

/// The socket's mode from membership (None: no access). A blocking read in one transaction, like
/// `read`: call it on the blocking pool.
fn board_mode_sync(st: &AppState, key: &str, user: Option<&str>) -> ApiResult<Option<Mode>> {
    st.read(|conn| {
        conn.execute_batch("BEGIN")?;
        let r = boards::board_access(conn, key, user);
        let _ = conn.execute_batch("COMMIT");
        Ok(r?.and_then(|a| a.mode))
    })
}

/// Re-reads membership; false when the socket was closed (revoked or expired).
async fn recheck(st: &Arc<AppState>, c: &Conn) -> ApiResult<bool> {
    if session_expired(st, c) {
        return Ok(false);
    }
    let (key, user) = (c.key.clone(), c.user_id.clone());
    let mode = blocking(st, move |s| board_mode_sync(s, &key, user.as_deref())).await?;
    if c.is_closing() {
        return Ok(false);
    }
    Ok(apply_mode_inline(c, mode))
}

/// Board chain only: the broadcast cursor, read before the room's first use.
async fn ensure_seq(st: &Arc<AppState>, key: &str, last: &mut Option<i64>) -> ApiResult<i64> {
    if let Some(s) = *last {
        return Ok(s);
    }
    let key = key.to_owned();
    let s = read(st, move |conn| boards::board_seq(conn, &key)).await?;
    *last = Some(s);
    Ok(s)
}

/// Board chain only: sends the rows above the cursor to the room's ready sockets as one delta and
/// advances the cursor. The batch author gets only the rows its own batch did not write (those
/// travel in its ack).
fn fan_out(
    room: &Room,
    last: &mut Option<i64>,
    since: i64,
    changes: ElementSet,
    writer: Option<(&Conn, &HashMap<String, i64>)>,
) {
    *last = Some(since.max(changes.seq));
    if changes.elements.is_empty() {
        return;
    }
    let mut delta = changes.fields();
    delta.insert("type".into(), "delta".into());
    let delta = Value::Object(delta);
    let peers = lock(&room.conns).clone();
    for peer in &peers {
        if !peer.is_ready() || writer.is_some_and(|(w, _)| w.id == peer.id) {
            continue;
        }
        peer.send(&delta);
    }
    let Some((w, written)) = writer else {
        return;
    };
    let seq_of = |id: &str| changes.meta.get(id).and_then(|m| m["seq"].as_i64());
    let others: Vec<&Value> = changes
        .elements
        .iter()
        .filter(|e| {
            let id = e["id"].as_str().unwrap_or_default();
            written.get(id).copied() != seq_of(id)
        })
        .collect();
    if others.is_empty() {
        return;
    }
    let meta: Map<String, Value> = others
        .iter()
        .filter_map(|e| {
            let id = e["id"].as_str()?;
            Some((id.to_owned(), changes.meta.get(id)?.clone()))
        })
        .collect();
    w.send(&json!({"type": "delta", "seq": changes.seq, "elements": others, "meta": meta}));
}

/// Fans out rows written outside a socket (agent writes, ticket 4b): every row above the board's
/// last broadcast goes to its open sockets as one delta. A board without open sockets is a no-op.
pub async fn notify_board_changed(st: &Arc<AppState>, board_id: &str) {
    let key = board_id.to_ascii_lowercase();
    let Some(room) = st.boards.room(&key) else {
        return;
    };
    let mut last = room.chain.lock().await;
    let r = async {
        let since = ensure_seq(st, &key, &mut last).await?;
        let k = key.clone();
        let changes = read(st, move |conn| boards::changes_since(conn, &k, since)).await?;
        fan_out(&room, &mut last, since, changes, None);
        Ok::<_, ApiError>(())
    }
    .await;
    if let Err(e) = r {
        eprintln!("cboard: board notify failed on {key}: {}", e.message);
    }
}

fn schedule_presence(room: &Arc<Room>, interval: Duration) {
    if room.presence_scheduled.swap(true, Ordering::SeqCst) {
        return;
    }
    let room = Arc::clone(room);
    tokio::spawn(async move {
        tokio::time::sleep(interval).await;
        room.presence_scheduled.store(false, Ordering::SeqCst);
        let conns = lock(&room.conns).clone();
        let peers: Vec<(String, Value)> = conns
            .iter()
            .filter(|c| c.is_ready())
            .filter_map(|c| Some((c.id.clone(), lock(&c.state).presence.clone()?)))
            .collect();
        for c in conns.iter().filter(|c| c.is_ready()) {
            let others: Vec<&Value> = peers
                .iter()
                .filter(|(id, _)| *id != c.id)
                .map(|(_, p)| p)
                .collect();
            c.send(&json!({"type": "presence", "peers": others}));
        }
    });
}

async fn handle_frame(
    st: &Arc<AppState>,
    c: &Arc<Conn>,
    room: &Arc<Room>,
    ops: &mut Bucket,
    frame: Frame,
) -> ApiResult<()> {
    if c.is_closing() {
        return Ok(());
    }
    let text = match frame {
        Frame::Binary => {
            c.close(close::BAD_REQUEST, "binary_frame");
            return Ok(());
        }
        Frame::Text(t) => t,
    };
    if text.len() > MAX_MESSAGE_BYTES {
        c.close(close::TOO_LARGE, "frame_too_large");
        return Ok(());
    }
    let message = match parse_client_message(&text) {
        Ok(m) => m,
        Err(code) => {
            c.close(code, "invalid_frame");
            return Ok(());
        }
    };
    match message {
        ClientMessage::Ping => c.send(&json!({"type": "pong"})),
        ClientMessage::Hello { last_seq } => {
            if c.helloed.swap(true, Ordering::SeqCst) {
                c.close(close::BAD_REQUEST, "duplicate_hello");
                return Ok(());
            }
            hello(st, c, room, last_seq).await?;
            if c.is_ready() {
                schedule_presence(room, st.boards.opts.presence_interval);
            }
        }
        ClientMessage::Ops {
            client_op_id,
            elements,
        } => {
            if !c.is_ready() {
                c.close(close::BAD_REQUEST, "hello_required");
                return Ok(());
            }
            handle_ops(st, c, room, ops, client_op_id, elements).await?;
        }
        ClientMessage::Presence {
            pointer,
            selection,
            tool,
        } => {
            if !c.is_ready() {
                return Ok(());
            }
            lock(&c.state).presence = Some(json!({
                "connectionId": c.id,
                "userId": c.user_id,
                "pointer": pointer,
                "selection": selection,
                "tool": tool,
            }));
            schedule_presence(room, st.boards.opts.presence_interval);
        }
    }
    Ok(())
}

async fn hello(
    st: &Arc<AppState>,
    c: &Arc<Conn>,
    room: &Arc<Room>,
    last_seq: Option<i64>,
) -> ApiResult<()> {
    let mut last = room.chain.lock().await;
    if c.is_closing() || session_expired(st, c) {
        return Ok(());
    }
    let (key, user) = (c.key.clone(), c.user_id.clone());
    let result = read(st, move |conn| {
        boards::hello_read(conn, &key, user.as_deref(), last_seq)
    })
    .await?;
    if c.is_closing() {
        return Ok(());
    }
    let Some(hs) = result else {
        apply_mode_inline(c, None);
        return Ok(());
    };
    if !apply_mode_inline(c, Some(hs.mode)) {
        return Ok(());
    }
    if last.is_none() {
        *last = Some(hs.snapshot.seq);
    }
    let mut msg = hs.snapshot.fields();
    msg.insert("type".into(), "snapshot".into());
    msg.insert("protocol".into(), PROTOCOL_VERSION.into());
    msg.insert("boardId".into(), c.board_id.clone().into());
    let surface = lock(&c.state).surface;
    msg.insert("surface".into(), surface.as_str().into());
    msg.insert("mode".into(), mode_str(hs.mode).into());
    c.send(&Value::Object(msg));
    c.ready.store(true, Ordering::SeqCst);
    Ok(())
}

async fn handle_ops(
    st: &Arc<AppState>,
    c: &Arc<Conn>,
    room: &Arc<Room>,
    ops: &mut Bucket,
    client_op_id: String,
    elements: Vec<WireElement>,
) -> ApiResult<()> {
    let ids: Vec<String> = elements.iter().map(|e| e.id.clone()).collect();
    let id_refs = || ids.iter().map(String::as_str).collect::<Vec<_>>();
    let mut last = room.chain.lock().await;
    if !ops.take() {
        // No database work for a client over its rate; still ordered behind earlier deltas.
        let seq = ensure_seq(st, &c.key, &mut last).await?;
        c.send(&boards::refused_ack(
            &client_op_id,
            &id_refs(),
            "rate_limited",
            seq,
            None,
        ));
        return Ok(());
    }
    if c.is_closing() || session_expired(st, c) {
        return Ok(());
    }
    // Read-mode sockets re-check too: a promotion takes effect, a removal closes.
    if c.mode() != Some(Mode::Edit) && !recheck(st, c).await? {
        return Ok(());
    }
    if let (Some(Mode::Edit), Some(user)) = (c.mode(), c.user_id.clone()) {
        let since = ensure_seq(st, &c.key, &mut last).await?;
        let (key, op_id) = (c.key.clone(), client_op_id.clone());
        let elements = elements.clone();
        // The rows above the cursor are read in the same writer transaction: with one writer
        // that is exactly what a read right after the commit would see.
        let outcome = blocking(st, move |s| {
            let now = s.now();
            Ok(s.db.write(|conn| {
                Ok::<_, cboard_storage::DbError>(
                    match boards::apply_ops(conn, now, &key, &user, &op_id, &elements)? {
                        ApplyResult::Applied { ack, written } => {
                            Ok((ack, written, boards::changes_since(conn, &key, since)?))
                        }
                        ApplyResult::Refused { mode } => Err(mode),
                    },
                )
            })?)
        })
        .await?;
        match outcome {
            Ok((ack, written, changes)) => {
                // Deltas (in commit order) go out before the ack.
                fan_out(room, &mut last, since, changes, Some((c, &written)));
                c.send(&ack);
                if !written.is_empty() {
                    let bkey = c.key.clone();
                    if let Ok(Some(pid)) = read(st, move |conn| {
                        Ok(rusqlite::OptionalExtension::optional(conn.query_row(
                            "SELECT project_id FROM whiteboards WHERE id = ?1",
                            [&bkey],
                            |r| r.get::<_, String>(0),
                        ))?)
                    })
                    .await
                    {
                        st.sync.notify_local_change(&pid);
                    }
                }
                return Ok(());
            }
            Err(mode) => {
                if !apply_mode_inline(c, mode) {
                    return Ok(());
                }
            }
        }
    }
    let (key, lookup) = (c.key.clone(), ids.clone());
    let (_, by_id) = read(st, move |conn| {
        let refs: Vec<&str> = lookup.iter().map(String::as_str).collect();
        boards::current(conn, &key, &refs)
    })
    .await?;
    // The ack seq never runs ahead of the deltas this socket was sent.
    let seq = ensure_seq(st, &c.key, &mut last).await?;
    c.send(&boards::refused_ack(
        &client_op_id,
        &id_refs(),
        "read_only",
        seq,
        Some(&by_id),
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(max_buffered: usize) -> (Conn, mpsc::UnboundedReceiver<Out>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let c = Conn {
            id: "c".into(),
            board_id: "b".into(),
            key: "b".into(),
            user_id: None,
            expires_at_ms: None,
            state: Mutex::new(ConnState {
                surface: Surface::Human,
                mode: Some(Mode::Read),
                presence: None,
                room: None,
            }),
            helloed: AtomicBool::new(false),
            ready: AtomicBool::new(true),
            closing: AtomicBool::new(false),
            closed: Notify::new(),
            perm_gen: AtomicU64::new(0),
            out: tx,
            buffered: Arc::new(AtomicUsize::new(0)),
            max_buffered,
        };
        (c, rx)
    }

    /// A socket whose unsent bytes pass the limit is closed 1013 and gets nothing more.
    #[test]
    fn ws_slow_consumer_closes_1013() {
        let (c, mut rx) = conn(16);
        c.send(&json!({"type": "pong", "pad": "0123456789abcdef"}));
        c.send(&json!({"type": "pong"}));
        c.send(&json!({"type": "pong"}));
        assert!(matches!(rx.try_recv(), Ok(Out::Text(_))));
        assert!(matches!(
            rx.try_recv(),
            Ok(Out::Close(1013, "slow_consumer"))
        ));
        assert!(rx.try_recv().is_err(), "nothing after the close");
    }

    #[test]
    fn ws_mode_changes_push_perm_and_revocation_closes() {
        let (c, mut rx) = conn(1 << 20);
        assert!(apply_mode(&c, Some(Mode::Read)), "unchanged: no message");
        assert!(rx.try_recv().is_err());
        assert!(apply_mode(&c, Some(Mode::Edit)));
        match rx.try_recv() {
            Ok(Out::Text(t)) => assert_eq!(
                serde_json::from_str::<serde_json::Value>(&t).unwrap(),
                json!({"type": "perm", "mode": "edit"}),
            ),
            _ => panic!("perm expected"),
        }
        assert!(!apply_mode(&c, None));
        assert!(matches!(
            rx.try_recv(),
            Ok(Out::Close(4403, "permission_revoked"))
        ));
    }

    /// A decision made while handling a frame makes an older background check stale (#307).
    #[test]
    fn ws_inline_decision_bumps_perm_gen() {
        let (c, _rx) = conn(1 << 20);
        assert!(apply_mode_inline(&c, Some(Mode::Read)));
        assert_eq!(c.perm_gen.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ws_inline_mode_change_while_not_ready_suppresses_perm_and_bumps_perm_gen() {
        let (c, mut rx) = conn(1 << 20);
        c.ready.store(false, Ordering::SeqCst);
        assert!(apply_mode_inline(&c, Some(Mode::Edit)));
        assert_eq!(c.mode(), Some(Mode::Edit));
        assert_eq!(c.perm_gen.load(Ordering::SeqCst), 1);
        assert!(rx.try_recv().is_err(), "no perm frame while !ready");
        finish_check(&c, 0, Ok(None));
        assert!(!c.is_closing(), "stale background revocation is dropped");
        assert_eq!(c.mode(), Some(Mode::Edit));
        assert!(!apply_mode_inline(&c, None));
        assert_eq!(c.perm_gen.load(Ordering::SeqCst), 2);
        assert!(matches!(
            rx.try_recv(),
            Ok(Out::Close(4403, "permission_revoked"))
        ));
    }

    #[test]
    fn ws_stale_background_check_is_dropped() {
        let (c, mut rx) = conn(1 << 20);
        c.perm_gen.fetch_add(1, Ordering::SeqCst);
        finish_check(&c, 0, Ok(None));
        assert!(!c.is_closing(), "a stale revocation does not close");
        assert_eq!(c.mode(), Some(Mode::Read));
        finish_check(&c, 0, Err(ApiError::internal("stale")));
        assert!(!c.is_closing(), "a stale error does not close");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ws_current_background_check_applies() {
        let (c, mut rx) = conn(1 << 20);
        finish_check(&c, 0, Ok(Some(Mode::Edit)));
        assert!(matches!(rx.try_recv(), Ok(Out::Text(_))), "perm pushed");
        finish_check(&c, 0, Ok(None));
        assert!(matches!(
            rx.try_recv(),
            Ok(Out::Close(4403, "permission_revoked"))
        ));
    }

    #[test]
    fn ws_background_check_error_closes_internal() {
        let (c, mut rx) = conn(1 << 20);
        finish_check(&c, 0, Err(ApiError::internal("join")));
        assert!(matches!(
            rx.try_recv(),
            Ok(Out::Close(code, "internal_error")) if code == close::INTERNAL
        ));
    }

    #[test]
    fn ws_bucket_refills() {
        let mut b = Bucket::new(Rate {
            per_second: 1000.0,
            burst: 2.0,
        });
        assert!(b.take() && b.take());
        assert!(!b.take());
        std::thread::sleep(Duration::from_millis(5));
        assert!(b.take(), "refilled");
    }
}

#[cfg(test)]
mod oracle {
    use super::*;
    use crate::{build_app_with_state, ensure_local_user, ServerConfig};
    use cboard_core::{seams::Clock, time::Timestamp};
    use cboard_storage::{boards::ApplyResult, Db, DbError};
    use std::sync::atomic::AtomicI64;

    struct TestClock(AtomicI64);

    impl Clock for TestClock {
        fn now(&self) -> Timestamp {
            Timestamp::from_unix_ms(self.0.load(Ordering::SeqCst))
        }
    }

    #[derive(Debug, PartialEq)]
    enum ComparableOut {
        Text(Value),
        Close(u16, &'static str),
        Other(&'static str),
    }

    fn drain_out(rx: &mut mpsc::UnboundedReceiver<Out>) -> Vec<ComparableOut> {
        let mut out = Vec::new();
        while let Ok(o) = rx.try_recv() {
            out.push(match o {
                Out::Text(t) => ComparableOut::Text(serde_json::from_str(&t).unwrap()),
                Out::Close(code, reason) => ComparableOut::Close(code, reason),
                Out::Binary(_) => ComparableOut::Other("binary"),
                Out::Ping => ComparableOut::Other("ping"),
            });
        }
        out
    }

    /// Unmodified 3-read baseline `hello` for differential comparison against `super::hello`.
    async fn hello_reference(
        st: &Arc<AppState>,
        c: &Arc<Conn>,
        room: &Arc<Room>,
        last_seq: Option<i64>,
    ) -> ApiResult<()> {
        let mut last = room.chain.lock().await;
        if c.is_closing() || !recheck(st, c).await? {
            return Ok(());
        }
        let Some(mode) = c.mode() else {
            return Ok(());
        };
        ensure_seq(st, &c.key, &mut last).await?;
        let key = c.key.clone();
        let snap = read(st, move |conn| boards::snapshot(conn, &key, last_seq)).await?;
        let mut msg = snap.fields();
        msg.insert("type".into(), "snapshot".into());
        msg.insert("protocol".into(), PROTOCOL_VERSION.into());
        msg.insert("boardId".into(), c.board_id.clone().into());
        let surface = lock(&c.state).surface;
        msg.insert("surface".into(), surface.as_str().into());
        msg.insert("mode".into(), mode_str(mode).into());
        c.send(&Value::Object(msg));
        c.ready.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn make_pair(
        board_id: &str,
        user_id: Option<&str>,
        expires_at_ms: Option<i64>,
        initial_mode: Option<Mode>,
        closing: bool,
        init_cursor: Option<i64>,
    ) -> (Arc<Conn>, Arc<Room>, mpsc::UnboundedReceiver<Out>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let room = Arc::new(Room {
            key: board_id.to_ascii_lowercase(),
            chain: AsyncMutex::new(init_cursor),
            conns: Mutex::new(Vec::new()),
            presence_scheduled: AtomicBool::new(false),
        });
        let c = Arc::new(Conn {
            id: Id::new_v7().to_string(),
            board_id: board_id.to_owned(),
            key: board_id.to_ascii_lowercase(),
            user_id: user_id.map(str::to_owned),
            expires_at_ms,
            state: Mutex::new(ConnState {
                surface: Surface::Human,
                mode: initial_mode,
                presence: None,
                room: Some(Arc::clone(&room)),
            }),
            helloed: AtomicBool::new(true),
            ready: AtomicBool::new(false),
            closing: AtomicBool::new(closing),
            closed: Notify::new(),
            perm_gen: AtomicU64::new(0),
            out: tx,
            buffered: Arc::new(AtomicUsize::new(0)),
            max_buffered: 1 << 20,
        });
        (c, room, rx)
    }

    fn rect_el(id: &str, version: i64, nonce: i64) -> WireElement {
        let v = json!({
            "id": id,
            "type": "rectangle",
            "x": 1,
            "y": 2,
            "width": 10,
            "height": 10,
            "version": version,
            "versionNonce": nonce,
            "index": "a0",
            "isDeleted": false,
        });
        WireElement {
            id: id.to_owned(),
            version,
            version_nonce: nonce,
            index: Some("a0".into()),
            is_deleted: false,
            data: v.as_object().unwrap().clone(),
        }
    }

    #[tokio::test]
    async fn ws_hello_matches_three_read_oracle_state_transitions() {
        let t0 = 1_800_000_000_000_i64;
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(dir.path().join("ws_oracle.db")).unwrap());
        cboard_storage::migrate::migrate(&db).unwrap();
        let clock = Arc::new(TestClock(AtomicI64::new(t0)));
        let ids = cboard_core::seams::SystemIdGen;
        let owner = ensure_local_user(&db, &ids, clock.now()).unwrap();
        let mut cfg = ServerConfig::new(Arc::clone(&db), vec![7u8; 32], owner.clone());
        cfg.clock = clock.clone();
        cfg.start_background = false;
        let (_router, st) = build_app_with_state(cfg).unwrap();

        let proj =
            cboard_storage::projects::create(&db, &ids, clock.now(), &owner, "Oracle", "private")
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
        let board: String = db
            .reader()
            .unwrap()
            .query_row(
                "SELECT id FROM whiteboards WHERE project_id = ?1 AND surface = 'human'",
                [&proj],
                |r| r.get(0),
            )
            .unwrap();

        // Seed 3 elements (seqs 1, 2, 3).
        db.write(|c| {
            for (op_id, el) in [
                ("op-1", rect_el("e1", 1, 1)),
                ("op-2", rect_el("e2", 1, 1)),
                ("op-3", rect_el("e3", 1, 1)),
            ] {
                match boards::apply_ops(c, clock.now(), &board, &owner, op_id, &[el])? {
                    ApplyResult::Applied { .. } => {}
                    ApplyResult::Refused { mode } => panic!("refused: {mode:?}"),
                }
            }
            Ok::<(), DbError>(())
        })
        .unwrap();

        let viewer = Id::new_v7().to_string();
        let revoked = Id::new_v7().to_string();
        db.write(|c| {
            c.execute(
                "INSERT INTO users(id, display_name, created_at) VALUES (?1, 'Viewer', ?2)",
                (&viewer, clock.now().to_string()),
            )?;
            c.execute(
                "INSERT INTO project_members(project_id, user_id, role) VALUES (?1, ?2, 'viewer')",
                (&proj, &viewer),
            )?;
            c.execute(
                "INSERT INTO users(id, display_name, created_at) VALUES (?1, 'Revoked', ?2)",
                (&revoked, clock.now().to_string()),
            )?;
            c.execute(
                "INSERT INTO project_members(project_id, user_id, role, removed_at)
                 VALUES (?1, ?2, 'editor', ?3)",
                (&proj, &revoked, clock.now().to_string()),
            )?;
            Ok::<(), DbError>(())
        })
        .unwrap();

        // (label, user, expires_at_ms, initial_mode_at_join, closing)
        type Scenario<'a> = (&'a str, Option<&'a str>, Option<i64>, Option<Mode>, bool);
        let scenarios: Vec<Scenario<'_>> = vec![
            (
                "valid_edit",
                Some(&owner),
                Some(t0 + 60_000),
                Some(Mode::Edit),
                false,
            ),
            (
                "valid_read",
                Some(&viewer),
                Some(t0 + 60_000),
                Some(Mode::Read),
                false,
            ),
            (
                "demoted_since_join",
                Some(&viewer),
                Some(t0 + 60_000),
                Some(Mode::Edit),
                false,
            ),
            (
                "promoted_since_join",
                Some(&owner),
                Some(t0 + 60_000),
                Some(Mode::Read),
                false,
            ),
            (
                "revoked_since_join",
                Some(&revoked),
                Some(t0 + 60_000),
                Some(Mode::Edit),
                false,
            ),
            (
                "expired_session",
                Some(&owner),
                Some(t0),
                Some(Mode::Edit),
                false,
            ),
            (
                "already_closing",
                Some(&owner),
                Some(t0 + 60_000),
                Some(Mode::Edit),
                true,
            ),
        ];
        let cursors = [None, Some(0), Some(1), Some(3)];
        let last_seqs = [None, Some(0), Some(1), Some(3), Some(99)];

        let mut checks = 0usize;
        for (label, user, exp, init_mode, closing) in scenarios {
            for &ic in &cursors {
                for &ls in &last_seqs {
                    let (c_ref, r_ref, mut rx_ref) =
                        make_pair(&board, user, exp, init_mode, closing, ic);
                    let (c_opt, r_opt, mut rx_opt) =
                        make_pair(&board, user, exp, init_mode, closing, ic);

                    hello_reference(&st, &c_ref, &r_ref, ls).await.unwrap();
                    super::hello(&st, &c_opt, &r_opt, ls).await.unwrap();

                    let ref_state = (
                        drain_out(&mut rx_ref),
                        c_ref.is_ready(),
                        c_ref.is_closing(),
                        c_ref.mode(),
                        c_ref.perm_gen.load(Ordering::SeqCst),
                        *r_ref.chain.lock().await,
                    );
                    let opt_state = (
                        drain_out(&mut rx_opt),
                        c_opt.is_ready(),
                        c_opt.is_closing(),
                        c_opt.mode(),
                        c_opt.perm_gen.load(Ordering::SeqCst),
                        *r_opt.chain.lock().await,
                    );
                    assert_eq!(
                        opt_state, ref_state,
                        "mismatch in scenario={label} init_cursor={ic:?} last_seq={ls:?}"
                    );
                    checks += 1;
                }
            }
        }
        assert_eq!(checks, 7 * cursors.len() * last_seqs.len());
    }
}
