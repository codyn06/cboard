//! `/ws/scene/:project`: ephemeral frames between local tabs through the project's hub,
//! "changed" hints after commits, and the socket's auth matrix. "Refused" means the server closes
//! the socket with a 44xx code right after the upgrade.

mod common;

use cboard_core::ink::InkPoint;
use cboard_core::presence::{CursorState, Ephemeral, LiveStrokeChunk, SelectionState};
use cboard_server::scene_ws::SocketOptions;
use cboard_sync::client::TAG_EPHEMERAL;
use common::{TestApp, ORIGIN};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{net::SocketAddr, time::Duration};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    MaybeTlsStream, WebSocketStream,
};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
const WAIT: Duration = Duration::from_secs(30);

async fn connect(addr: SocketAddr, project: &str, headers: &[(&'static str, String)]) -> Socket {
    let mut req = format!("ws://{addr}/ws/scene/{project}")
        .into_client_request()
        .unwrap();
    for (k, v) in headers {
        req.headers_mut()
            .insert(*k, HeaderValue::from_str(v).unwrap());
    }
    connect_async(req).await.unwrap().0
}

fn session(app: &TestApp) -> Vec<(&'static str, String)> {
    vec![
        ("origin", ORIGIN.to_owned()),
        (
            "cookie",
            format!("cboard_session={}", app.cookie.clone().unwrap()),
        ),
    ]
}

enum Got {
    Text(Value),
    Binary(Vec<u8>),
    Closed(u16, String),
}

async fn next(ws: &mut Socket, wait: Duration) -> Option<Got> {
    loop {
        let m = tokio::time::timeout(wait, ws.next()).await.ok()?;
        return Some(match m {
            Some(Ok(Message::Text(t))) => Got::Text(serde_json::from_str(t.as_str()).unwrap()),
            Some(Ok(Message::Binary(b))) => Got::Binary(b.to_vec()),
            Some(Ok(Message::Close(Some(f)))) => {
                Got::Closed(u16::from(f.code), f.reason.to_string())
            }
            Some(Ok(Message::Close(None))) | None | Some(Err(_)) => {
                Got::Closed(1005, String::new())
            }
            Some(Ok(_)) => continue,
        });
    }
}

async fn text(ws: &mut Socket) -> Value {
    match next(ws, WAIT).await {
        Some(Got::Text(v)) => v,
        Some(Got::Binary(_)) => panic!("binary frame, text expected"),
        Some(Got::Closed(c, r)) => panic!("closed {c} {r}"),
        None => panic!("no frame within WAIT"),
    }
}

async fn binary(ws: &mut Socket) -> Vec<u8> {
    match next(ws, WAIT).await {
        Some(Got::Binary(b)) => b,
        Some(Got::Text(v)) => panic!("text frame {v}, binary expected"),
        Some(Got::Closed(c, r)) => panic!("closed {c} {r}"),
        None => panic!("no frame within WAIT"),
    }
}

async fn closed(ws: &mut Socket) -> (u16, String) {
    loop {
        match next(ws, WAIT).await {
            Some(Got::Closed(c, r)) => return (c, r),
            Some(_) => continue,
            None => panic!("no close within WAIT"),
        }
    }
}

/// Connects and waits for `ready`; returns the socket and its mode.
async fn join(addr: SocketAddr, project: &str, app: &TestApp) -> (Socket, String) {
    let mut ws = connect(addr, project, &session(app)).await;
    let ready = text(&mut ws).await;
    assert_eq!(ready["type"], "ready", "{ready}");
    let mode = ready["mode"].as_str().unwrap().to_owned();
    (ws, mode)
}

fn cursor(peer: u64, x: f32) -> Vec<u8> {
    let mut f = vec![TAG_EPHEMERAL];
    f.extend(
        Ephemeral::Cursor(CursorState {
            peer,
            x,
            y: 2.0,
            node_id: None,
        })
        .encode()
        .unwrap(),
    );
    f
}

async fn app() -> (TestApp, SocketAddr) {
    let mut app = TestApp::with_config(|c| {
        c.scene_sockets = SocketOptions {
            permission_poll: Duration::from_millis(50),
            ..SocketOptions::default()
        }
    });
    app.login().await;
    let addr = app.serve().await;
    (app, addr)
}

#[tokio::test]
async fn ws_scene_ephemeral_round_trip_between_two_clients() {
    let (mut app, addr) = app().await;
    let p = app.project("Live").await;
    let (mut a, mode) = join(addr, &p, &app).await;
    assert_eq!(mode, "edit");
    let (mut b, _) = join(addr, &p, &app).await;

    let frame = cursor(7, 4.5);
    a.send(Message::Binary(frame.clone().into())).await.unwrap();
    assert_eq!(binary(&mut b).await, frame);
    let back = cursor(8, 1.0);
    b.send(Message::Binary(back.clone().into())).await.unwrap();
    assert_eq!(
        binary(&mut a).await,
        back,
        "a gets b's frame, not an echo of its own"
    );

    // Malformed frames are dropped by the hub, not relayed.
    a.send(Message::Binary(vec![TAG_EPHEMERAL, 9, 9].into()))
        .await
        .unwrap();
    assert!(next(&mut b, Duration::from_millis(300)).await.is_none());
}

#[tokio::test]
async fn ws_scene_changed_hint_after_a_commit() {
    let (mut app, addr) = app().await;
    let p = app.project("Hints").await;
    let (mut ws, _) = join(addr, &p, &app).await;
    let r = app
        .post(
            &format!("/v1/projects/{p}/scene/ops"),
            json!([{"op": "create", "kind": "SpatialCanvas"}]),
        )
        .await;
    assert_eq!(r.status, 200);
    let revision = &r.json()["revision"];
    assert!(revision.is_u64());
    assert_eq!(
        text(&mut ws).await,
        json!({"type": "changed", "revision": revision})
    );
}

#[tokio::test]
async fn ws_scene_refuses_anonymous_bad_origin_and_outsiders() {
    let (mut app, addr) = app().await;
    let p = app.project("Guarded").await;

    let mut ws = connect(addr, &p, &[("origin", ORIGIN.to_owned())]).await;
    assert_eq!(closed(&mut ws).await, (4401, "session".into()));

    let mut h = session(&app);
    h[0].1 = "http://evil.example".into();
    let mut ws = connect(addr, &p, &h).await;
    assert_eq!(closed(&mut ws).await, (4403, "origin".into()));

    let mut h = session(&app);
    h.push(("authorization", "Bearer x".into()));
    let mut ws = connect(addr, &p, &h).await;
    assert_eq!(closed(&mut ws).await, (4403, "agent".into()));

    let other = app.other_user("Other");
    let (theirs, _, _) = app.project_of(&other, "Theirs", "private");
    let mut ws = connect(addr, &theirs, &session(&app)).await;
    assert_eq!(closed(&mut ws).await, (4404, "no_access".into()));
    let mut ws = connect(addr, "not-a-uuid", &session(&app)).await;
    assert_eq!(closed(&mut ws).await, (4404, "no_access".into()));
}

#[tokio::test]
async fn ws_scene_viewer_receives_but_cannot_send() {
    let (app, addr) = app().await;
    let other = app.other_user("Owner");
    let (p, _, _) = app.project_of(&other, "Shared", "private");
    app.set_role(&p, &app.user, Some("viewer"));
    let (mut viewer, mode) = join(addr, &p, &app).await;
    assert_eq!(mode, "read");
    // Another local tab or the relay room loop, as a hub participant.
    let hub = app.state.as_ref().unwrap().sync.scene_hub(&p);
    let (peer, mut rx) = (hub.participant_id(), hub.subscribe());

    viewer
        .send(Message::Binary(cursor(1, 1.0).into()))
        .await
        .unwrap();
    let dropped = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(dropped.is_err(), "a viewer's frames are dropped");

    let frame = cursor(2, 3.0);
    assert!(hub.publish(peer, &frame));
    assert_eq!(binary(&mut viewer).await, frame, "viewers still receive");
}

#[tokio::test]
async fn ws_scene_role_change_updates_the_mode() {
    let (app, addr) = app().await;
    let other = app.other_user("Owner");
    let (p, _, _) = app.project_of(&other, "Roles", "private");
    app.set_role(&p, &app.user, Some("editor"));
    let (mut ws, mode) = join(addr, &p, &app).await;
    assert_eq!(mode, "edit");
    app.set_role(&p, &app.user, Some("viewer"));
    assert_eq!(text(&mut ws).await, json!({"type": "perm", "mode": "read"}));
    app.set_role(&p, &app.user, Some("editor"));
    assert_eq!(text(&mut ws).await, json!({"type": "perm", "mode": "edit"}));
}

#[tokio::test]
async fn ws_scene_member_sends_to_the_hub() {
    let (mut app, addr) = app().await;
    let p = app.project("Hub").await;
    let hub = app.state.as_ref().unwrap().sync.scene_hub(&p);
    let mut rx = hub.subscribe();
    let (mut ws, _) = join(addr, &p, &app).await;
    let frame = cursor(3, 9.0);
    ws.send(Message::Binary(frame.clone().into()))
        .await
        .unwrap();
    let got = tokio::time::timeout(WAIT, rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        &*got.bytes,
        frame.as_slice(),
        "the relay room loop sees local frames"
    );
}

#[tokio::test]
async fn ws_scene_role_revoked_closes_the_socket() {
    let (app, addr) = app().await;
    let other = app.other_user("Owner");
    let (p, _, _) = app.project_of(&other, "Revoked", "private");
    app.set_role(&p, &app.user, Some("editor"));
    let (mut ws, _) = join(addr, &p, &app).await;
    app.set_role(&p, &app.user, None);
    assert_eq!(closed(&mut ws).await, (4403, "permission_revoked".into()));
}

#[tokio::test]
async fn ws_scene_session_expiry_closes_the_socket() {
    let (mut app, addr) = app().await;
    let p = app.project("Expiry").await;
    let (mut ws, _) = join(addr, &p, &app).await;
    app.advance_secs(60 * 60 * 24 * 400);
    assert_eq!(closed(&mut ws).await, (4401, "session_expired".into()));
}

#[tokio::test]
async fn ws_scene_oversized_frame_closes_4413() {
    let (mut app, addr) = app().await;
    let p = app.project("Big").await;
    let (mut ws, _) = join(addr, &p, &app).await;
    ws.send(Message::Binary(vec![TAG_EPHEMERAL; 64 * 1024 + 2].into()))
        .await
        .unwrap();
    assert_eq!(closed(&mut ws).await, (4413, "frame_too_large".into()));
}

#[tokio::test]
async fn ws_scene_flood_is_dropped_then_closed() {
    let (mut app, addr) = app().await;
    let p = app.project("Flood").await;
    let (mut ws, _) = join(addr, &p, &app).await;
    for i in 0..400 {
        if ws
            .send(Message::Binary(cursor(1, i as f32).into()))
            .await
            .is_err()
        {
            break;
        }
    }
    assert_eq!(closed(&mut ws).await, (4429, "rate_limited".into()));
}

#[tokio::test]
async fn ws_scene_connection_cap() {
    let (mut app, addr) = app().await;
    let p = app.project("Crowd").await;
    let mut open = Vec::new();
    for _ in 0..cboard_server::scene_ws::MAX_CONNECTIONS_PER_PROJECT {
        open.push(join(addr, &p, &app).await.0);
    }
    let mut extra = connect(addr, &p, &session(&app)).await;
    assert_eq!(
        closed(&mut extra).await,
        (4429, "too_many_connections".into())
    );
    // Closing one frees a slot.
    let mut gone = open.pop().unwrap();
    gone.close(None).await.unwrap();
    while gone.next().await.is_some() {}
    let mut admitted = None;
    let deadline = tokio::time::Instant::now() + WAIT;
    while tokio::time::Instant::now() < deadline {
        let mut ws = connect(addr, &p, &session(&app)).await;
        match next(&mut ws, WAIT).await {
            Some(Got::Text(v)) if v["type"] == "ready" => {
                admitted = Some(ws);
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    assert!(admitted.is_some(), "a slot opened after a socket left");
}

#[tokio::test]
async fn ws_scene_plain_http_is_404() {
    let (mut app, _) = app().await;
    let p = app.project("Plain").await;
    let r = app.get(&format!("/ws/scene/{p}")).await;
    assert_eq!(r.status, 404);
}

fn live(peer: u64, seq: u32, n: usize, done: bool) -> Vec<u8> {
    let mut f = vec![TAG_EPHEMERAL];
    f.extend(
        Ephemeral::LiveStroke(LiveStrokeChunk {
            peer,
            stroke_id: [7; 16],
            seq,
            points: (0..n)
                .map(|i| InkPoint {
                    x: i as f32,
                    y: seq as f32,
                    pressure: 0.5,
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                })
                .collect(),
            done,
        })
        .encode()
        .unwrap(),
    );
    f
}

fn oplog_rows(app: &TestApp) -> i64 {
    app.db
        .writer()
        .query_row("SELECT count(*) FROM project_crdt_oplog", [], |r| r.get(0))
        .unwrap()
}

#[tokio::test]
async fn ws_scene_live_stroke_reaches_peer_without_oplog() {
    let (mut app, addr) = app().await;
    let p = app.project("Ink").await;
    let (mut a, _) = join(addr, &p, &app).await;
    let (mut b, _) = join(addr, &p, &app).await;
    let before = oplog_rows(&app);
    let frame = live(5, 0, 40, false);
    a.send(Message::Binary(frame.clone().into())).await.unwrap();
    assert_eq!(binary(&mut b).await, frame);
    let done = live(5, 1, 0, true);
    a.send(Message::Binary(done.clone().into())).await.unwrap();
    assert_eq!(binary(&mut b).await, done);
    assert_eq!(oplog_rows(&app), before, "live frames are never stored");
}

#[tokio::test]
async fn ws_scene_paced_live_strokes_and_cursors_stay_open() {
    // app()'s 50 ms permission poll: each poll is a database read that can take hundreds of ms
    // when tests run in parallel, and frame relay must keep flowing while one is in flight (#306).
    let (mut app, addr) = app().await;
    let p = app.project("Paced").await;
    let (mut a, _) = join(addr, &p, &app).await;
    let (mut b, _) = join(addr, &p, &app).await;
    // B reads while A sends; it keeps the live-stroke seqs and ignores caret frames.
    let reader = tokio::spawn(async move {
        let mut seqs = Vec::new();
        let stop = loop {
            match next(&mut b, WAIT).await {
                Some(Got::Binary(f)) => {
                    if let Ok(Ephemeral::LiveStroke(c)) = Ephemeral::decode(&f[1..]) {
                        seqs.push(c.seq);
                        if c.done {
                            break "done".to_owned();
                        }
                    }
                }
                Some(Got::Text(v)) => break format!("text frame {v}"),
                Some(Got::Closed(c, r)) => break format!("closed {c} {r}"),
                None => break "no frame within WAIT".to_owned(),
            }
        };
        (seqs, stop)
    });
    // 5 s: well past the 120-frame burst, so the steady 120/s refill is what is tested. The real
    // caret path sends a Selection and a Cursor frame together every 100 ms.
    let mut tick = tokio::time::interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let start = tokio::time::Instant::now();
    let (mut seq, mut last_caret, mut frames) = (0u32, start, 0u32);
    // A loaded machine ticks slowly: keep sending until the burst is clearly exceeded.
    while start.elapsed() < Duration::from_secs(5) || frames <= 150 {
        tick.tick().await;
        a.send(Message::Binary(live(9, seq, 8, false).into()))
            .await
            .unwrap();
        seq += 1;
        frames += 1;
        if last_caret.elapsed() >= Duration::from_millis(100) {
            last_caret = tokio::time::Instant::now();
            let sel = Ephemeral::Selection(SelectionState {
                peer: 9,
                node_ids: vec!["n".into()],
            });
            let mut f = vec![TAG_EPHEMERAL];
            f.extend(sel.encode().unwrap());
            a.send(Message::Binary(f.into())).await.unwrap();
            a.send(Message::Binary(cursor(9, 1.0).into()))
                .await
                .unwrap();
            frames += 2;
        }
    }
    a.send(Message::Binary(live(9, seq, 0, true).into()))
        .await
        .unwrap();
    let (seqs, stop) = reader.await.unwrap();
    // Timer granularity (about 15.6 ms on Windows) can stretch the 16 ms interval; what matters
    // is that more frames went out than the burst alone allows.
    assert!(frames > 150, "sent {frames} frames");
    // Ordered and nearly complete. A stalled receiver can still miss frames under load (the
    // hub drops for a lagging socket); the saved stroke covers that, so gaps are not failures.
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "in order");
    assert_eq!(
        seqs.last(),
        Some(&seq),
        "the done frame arrives (B's reader stopped: {stop})"
    );
    assert!(
        seqs.len() as f64 >= 0.9 * f64::from(seq + 1),
        "{} of {} chunks arrived",
        seqs.len(),
        seq + 1
    );
    assert!(
        next(&mut a, Duration::from_millis(300)).await.is_none(),
        "the sender's socket stays open"
    );
}
