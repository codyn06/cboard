//! `/ws/scene/:project_id`: the `/next` shell's live channel (D3). Binary frames are ephemeral
//! scene frames (`[tag][payload]`: presence, live strokes, asset notices) relayed both ways
//! through the project's `SceneHub`, so other local tabs and the relay room loop see them. The
//! server sends text frames: `{"type":"ready","mode":…}` once joined, `{"type":"perm","mode":…}`
//! on a role change and `{"type":"changed"}` after every scene commit (the client refetches).
//!
//! Same rules as the board socket (`ws.rs`): the upgrade is always accepted and refusals close
//! with a 44xx code; session plus membership; agents never get a socket; the permission poll
//! closes revoked or expired sessions; unsent bytes over the limit close 1013. Viewers receive
//! frames, and the frames they send are dropped.

use crate::{
    app::{blocking, AppState, Identity},
    csrf::same_site,
    errors::{map_access, ApiError, ApiResult},
    ws::{lock, write_loop, Bucket, Out, Rate},
};
use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        FromRequestParts,
    },
    http::{header, request::Parts, HeaderMap, Response},
};
use cboard_core::{
    board::{close, Mode},
    policy::{Action, Surface},
};
use cboard_storage::access::{self, AccessError, Principal};
use cboard_sync::hub::MAX_EPHEMERAL_BYTES;
use futures_util::{stream::SplitStream, StreamExt};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{broadcast, mpsc},
    task::JoinHandle,
    time::MissedTickBehavior,
};

pub const PATH_PREFIX: &str = "/ws/scene/";
/// Open scene sockets per project; one more is refused (4429 `too_many_connections`).
pub const MAX_CONNECTIONS_PER_PROJECT: usize = 32;
/// A frame is the tag byte plus at most the hub's payload cap (64 KiB).
pub const MAX_FRAME_BYTES: usize = MAX_EPHEMERAL_BYTES + 1;
/// Frames per second a socket may send; the excess is dropped.
pub const FRAME_RATE: Rate = Rate {
    per_second: 120.0,
    burst: 120.0,
};
/// Dropped frames within one second that close the socket 4429 (persistent abuse).
const MAX_DROPS_PER_SECOND: u32 = 120;

struct Room {
    changed: broadcast::Sender<&'static str>,
    sockets: usize,
}

/// Scene sockets by project (lowercase id); a room exists only while a socket is open, so a
/// headless server pays nothing.
#[derive(Default)]
pub struct Rooms {
    rooms: Mutex<HashMap<String, Room>>,
}

impl Rooms {
    /// A "changed" subscription, or None when the project already has the maximum of sockets.
    fn join(&self, project: &str) -> Option<broadcast::Receiver<&'static str>> {
        let mut rooms = lock(&self.rooms);
        let room = rooms.entry(project.to_owned()).or_insert_with(|| Room {
            changed: broadcast::channel(16).0,
            sockets: 0,
        });
        if room.sockets >= MAX_CONNECTIONS_PER_PROJECT {
            return None;
        }
        room.sockets += 1;
        Some(room.changed.subscribe())
    }

    fn leave(&self, project: &str) {
        let mut rooms = lock(&self.rooms);
        if let Some(room) = rooms.get_mut(project) {
            room.sockets -= 1;
            if room.sockets == 0 {
                rooms.remove(project);
            }
        }
    }

    /// Tells the project's open sockets that the scene changed.
    pub fn changed(&self, project: &str) {
        self.notify(project, "changed");
    }

    /// A graph invalidation carries no node data. Readers refetch with their own permissions.
    pub fn graph_changed(&self, project: &str) {
        self.notify(project, "graph_changed");
    }

    fn notify(&self, project: &str, kind: &'static str) {
        if let Some(room) = lock(&self.rooms).get(&project.to_ascii_lowercase()) {
            let _ = room.changed.send(kind);
        }
    }
}

struct Conn {
    out: mpsc::UnboundedSender<Out>,
    buffered: Arc<AtomicUsize>,
    max_buffered: usize,
    closing: AtomicBool,
}

impl Conn {
    fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    fn queue(&self, o: Out, n: usize) {
        if self.is_closing() {
            return;
        }
        if self.buffered.load(Ordering::SeqCst) > self.max_buffered {
            self.close(close::SLOW_CONSUMER, "slow_consumer");
            return;
        }
        self.buffered.fetch_add(n, Ordering::SeqCst);
        let _ = self.out.send(o);
    }

    fn text(&self, v: serde_json::Value) {
        let t = v.to_string();
        let n = t.len();
        self.queue(Out::Text(t), n);
    }

    fn close(&self, code: u16, reason: &'static str) {
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.out.send(Out::Close(code, reason));
    }
}

/// Upgrades `GET /ws/scene/:project_id`; a plain HTTP request is the reserved 404.
pub(crate) async fn upgrade(st: &Arc<AppState>, mut parts: Parts) -> Response<Body> {
    let raw = parts.uri.path()[PATH_PREFIX.len()..].to_owned();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(_) => return ApiError::not_found("no such route").into_response(),
    };
    let project = percent_encoding::percent_decode_str(&raw)
        .decode_utf8()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let st = Arc::clone(st);
    let headers = parts.headers;
    // Oversized frames close 4413 below; the transport cap is a backstop.
    ws.max_message_size(MAX_FRAME_BYTES * 2)
        .max_frame_size(MAX_FRAME_BYTES * 2)
        .on_upgrade(move |socket| run(st, socket, headers, project))
}

struct Admitted {
    user: String,
    expires_at_ms: i64,
    mode: Mode,
}

/// Edit for writers, read for other members, None for outsiders (and unknown projects). A
/// blocking database read: call it on the blocking pool.
fn access_mode_sync(st: &AppState, project: &str, user: &str) -> ApiResult<Option<Mode>> {
    st.read(|conn| {
        let p = Principal::Human {
            id: user.to_owned(),
        };
        let now = st.now();
        let write = access::authorize(
            conn,
            now,
            &p,
            project,
            Action::JournalWrite,
            Some(Surface::Human),
        );
        let read = || access::authorize(conn, now, &p, project, Action::JournalRead, None);
        Ok(match write {
            Ok(_) => Some(Mode::Edit),
            Err(AccessError::Db(e)) => return Err(map_access(AccessError::Db(e))),
            Err(AccessError::Denied { .. }) => match read() {
                Ok(_) => Some(Mode::Read),
                Err(AccessError::Denied { .. }) => None,
                Err(e) => return Err(map_access(e)),
            },
        })
    })
}

async fn access_mode(st: &Arc<AppState>, project: &str, user: &str) -> ApiResult<Option<Mode>> {
    let (project, user) = (project.to_owned(), user.to_owned());
    blocking(st, move |st| access_mode_sync(st, &project, &user)).await
}

async fn admit(
    st: &Arc<AppState>,
    headers: &HeaderMap,
    project: &str,
) -> Result<Admitted, (u16, &'static str)> {
    // Agents (bearer tokens) never get a socket; they write the scene over MCP.
    if headers.contains_key(header::AUTHORIZATION) {
        return Err((close::FORBIDDEN, "agent"));
    }
    if !same_site(headers, true, &st.allowed_origins) {
        return Err((close::FORBIDDEN, "origin"));
    }
    let Identity::Human(claims) = st.identify(headers) else {
        return Err((close::UNAUTHENTICATED, "session"));
    };
    let mode = access_mode(st, project, &claims.principal_id)
        .await
        .map_err(|_| (close::INTERNAL, "internal_error"))?
        .ok_or((close::BOARD_NOT_FOUND, "no_access"))?;
    Ok(Admitted {
        user: claims.principal_id,
        expires_at_ms: claims.expires_at * 1000,
        mode,
    })
}

async fn run(st: Arc<AppState>, socket: WebSocket, headers: HeaderMap, project: String) {
    let opts = st.boards.opts.clone();
    let (sink, mut stream) = socket.split();
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let buffered = Arc::new(AtomicUsize::new(0));
    let writer = tokio::spawn(write_loop(sink, out_rx, Arc::clone(&buffered)));
    let c = Conn {
        out: out_tx,
        buffered,
        max_buffered: opts.max_buffered_bytes,
        closing: AtomicBool::new(false),
    };
    match admit(&st, &headers, &project).await {
        Err((code, reason)) => c.close(code, reason),
        Ok(a) => match st.scene_rooms.join(&project) {
            None => c.close(close::RATE_LIMITED, "too_many_connections"),
            Some(changed) => {
                serve(&st, &c, &mut stream, &project, a, changed).await;
                st.scene_rooms.leave(&project);
            }
        },
    }
    // Like the board socket: after our close, read (and discard) until the peer answers or 2 s
    // pass, so a client still sending gets the close frame instead of a reset.
    c.close(1000, "");
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(m)) = stream.next().await {
            if matches!(m, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
}

async fn serve(
    st: &Arc<AppState>,
    c: &Conn,
    stream: &mut SplitStream<WebSocket>,
    project: &str,
    a: Admitted,
    mut changed: broadcast::Receiver<&'static str>,
) {
    let opts = &st.boards.opts;
    let hub = st.sync.scene_hub(project);
    let me = hub.participant_id();
    let mut frames = hub.subscribe();
    let mut mode = a.mode;
    c.text(json!({"type": "ready", "mode": mode.as_str()}));
    let mut bucket = Bucket::new(FRAME_RATE);
    let (mut window, mut drops) = (Instant::now(), 0u32);
    let start = tokio::time::Instant::now();
    let mut poll = tokio::time::interval_at(start + opts.permission_poll, opts.permission_poll);
    // A check slower than the interval must not be followed straight away by another (#306).
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The permission check in flight, if any. It runs on the blocking pool and is polled as its
    // own branch, so frame relay never waits on the database (#306).
    let mut check: Option<JoinHandle<ApiResult<Option<Mode>>>> = None;
    let mut heartbeat = tokio::time::interval_at(start + opts.heartbeat, opts.heartbeat);
    let mut alive = true;
    while !c.is_closing() {
        tokio::select! {
            m = stream.next() => {
                let bytes = match m {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Pong(_))) => { alive = true; continue; }
                    Some(Ok(Message::Binary(b))) => b,
                    // Text frames and pings carry nothing upstream.
                    Some(Ok(_)) => continue,
                };
                if bytes.len() > MAX_FRAME_BYTES {
                    c.close(close::TOO_LARGE, "frame_too_large");
                } else if mode == Mode::Edit {
                    if bucket.take() {
                        // The hub drops malformed frames.
                        hub.publish(me, &bytes);
                    } else {
                        if window.elapsed() >= Duration::from_secs(1) {
                            (window, drops) = (Instant::now(), 0);
                        }
                        drops += 1;
                        if drops > MAX_DROPS_PER_SECOND {
                            c.close(close::RATE_LIMITED, "rate_limited");
                        }
                    }
                }
            }
            f = frames.recv() => match f {
                Ok(f) if f.from != me => {
                    let n = f.bytes.len();
                    c.queue(Out::Binary(Bytes::copy_from_slice(&f.bytes)), n);
                }
                // Ephemeral frames: a lagging socket just misses some.
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            r = changed.recv() => match r {
                Ok(kind) => c.text(json!({"type": kind})),
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    c.text(json!({"type": "changed"}));
                    c.text(json!({"type": "graph_changed"}));
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = poll.tick() => {
                // Expiry first: it needs no database read, so it closes even while a check runs.
                if st.now().unix_ms() >= a.expires_at_ms {
                    c.close(close::UNAUTHENTICATED, "session_expired");
                    continue;
                }
                if check.is_none() {
                    let (st, project, user) = (Arc::clone(st), project.to_owned(), a.user.clone());
                    check = Some(tokio::task::spawn_blocking(move || {
                        access_mode_sync(&st, &project, &user)
                    }));
                }
            }
            // The guard runs before the future is built, so the unwrap never sees None.
            r = async { check.as_mut().unwrap().await }, if check.is_some() => {
                check = None;
                match r.map_err(ApiError::internal).and_then(|r| r) {
                    Ok(None) => c.close(close::FORBIDDEN, "permission_revoked"),
                    Ok(Some(m)) if m != mode => {
                        mode = m;
                        c.text(json!({"type": "perm", "mode": mode.as_str()}));
                    }
                    Ok(Some(_)) => {}
                    Err(e) => {
                        eprintln!("cboard: scene socket internal error on {project}: {}", e.message);
                        c.close(close::INTERNAL, "internal_error");
                    }
                }
            }
            _ = heartbeat.tick() => {
                if !alive {
                    break;
                }
                alive = false;
                let _ = c.out.send(Out::Ping);
            }
        }
    }
    // Cancels a check still queued on the blocking pool; one already running cannot be stopped,
    // so it finishes on its own (it owns its Arc<AppState>) and its result is dropped.
    if let Some(h) = check {
        h.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_invalidation_is_project_scoped_and_distinct_from_scene() {
        let rooms = Rooms::default();
        let mut reader = rooms.join("a").unwrap();
        rooms.graph_changed("b");
        assert!(reader.try_recv().is_err());
        rooms.graph_changed("a");
        rooms.changed("a");
        assert_eq!(reader.try_recv().unwrap(), "graph_changed");
        assert_eq!(reader.try_recv().unwrap(), "changed");
    }
    #[test]
    fn rooms_cap_and_release() {
        let rooms = Rooms::default();
        let subs: Vec<_> = (0..MAX_CONNECTIONS_PER_PROJECT)
            .map(|_| rooms.join("p").expect("under the cap"))
            .collect();
        assert!(rooms.join("p").is_none(), "33rd refused");
        assert!(rooms.join("q").is_some(), "per project");
        rooms.leave("p");
        assert!(rooms.join("p").is_some(), "a slot freed");
        drop(subs);
        for _ in 0..MAX_CONNECTIONS_PER_PROJECT {
            rooms.leave("p");
        }
        assert!(
            lock(&rooms.rooms).get("p").is_none(),
            "empty rooms are dropped"
        );
    }

    #[test]
    fn slow_consumer_closes_1013() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let c = Conn {
            out: tx,
            buffered: Arc::new(AtomicUsize::new(0)),
            max_buffered: 4,
            closing: AtomicBool::new(false),
        };
        c.queue(Out::Binary(Bytes::from_static(b"12345")), 5);
        c.queue(Out::Binary(Bytes::from_static(b"x")), 1);
        assert!(matches!(rx.try_recv(), Ok(Out::Binary(_))));
        assert!(matches!(
            rx.try_recv(),
            Ok(Out::Close(1013, "slow_consumer"))
        ));
        assert!(rx.try_recv().is_err());
    }
}
