//! Board WebSocket sync (ticket 3c): the golden `ws/*` transcripts replayed against a real listener,
//! two-client convergence, permission changes, rate limits and timers. Roles a single-user server
//! cannot hold come from projects owned by another user or from editing the membership table.

mod common;

use cboard_server::ws::{Rate, SyncOptions};
use common::{fixture, TestApp, ORIGIN};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{net::SocketAddr, time::Duration};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    MaybeTlsStream, WebSocketStream,
};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct Client {
    ws: Socket,
}

const WAIT: Duration = Duration::from_secs(5);

async fn connect(addr: SocketAddr, board: &str, headers: &[(&'static str, String)]) -> Client {
    let mut req = format!("ws://{addr}/ws/boards/{board}")
        .into_client_request()
        .unwrap();
    for (k, v) in headers {
        req.headers_mut()
            .insert(*k, HeaderValue::from_str(v).unwrap());
    }
    let (ws, _) = connect_async(req).await.unwrap();
    Client { ws }
}

impl Client {
    async fn send(&mut self, v: &Value) {
        self.send_text(v.to_string()).await;
    }

    async fn send_text(&mut self, s: String) {
        self.ws.send(Message::Text(s.into())).await.unwrap();
    }

    /// The next text frame; panics on a close or after 5 s.
    async fn recv(&mut self) -> Value {
        loop {
            let m = tokio::time::timeout(WAIT, self.ws.next())
                .await
                .expect("no frame within 5 s")
                .expect("socket ended")
                .expect("socket error");
            match m {
                Message::Text(t) => return serde_json::from_str(t.as_str()).unwrap(),
                Message::Close(f) => panic!("closed: {f:?}"),
                _ => continue,
            }
        }
    }

    /// The next frame that is not an empty presence broadcast (hello schedules one).
    async fn recv_main(&mut self) -> Value {
        loop {
            let v = self.recv().await;
            if !(v["type"] == "presence" && v["peers"] == json!([])) {
                return v;
            }
        }
    }

    /// Reads until the server's close frame; returns its code and reason.
    async fn closed(&mut self) -> (u16, String) {
        loop {
            let m = tokio::time::timeout(WAIT, self.ws.next())
                .await
                .expect("no close within 5 s");
            match m {
                Some(Ok(Message::Close(Some(f)))) => {
                    return (u16::from(f.code), f.reason.to_string())
                }
                Some(Ok(Message::Close(None))) | None | Some(Err(_)) => {
                    return (1005, String::new())
                }
                Some(Ok(_)) => continue,
            }
        }
    }

    async fn hello(&mut self, last_seq: Option<i64>) -> Value {
        self.send(&json!({"type": "hello", "protocol": 1, "lastSeq": last_seq}))
            .await;
        let s = self.recv_main().await;
        assert_eq!(s["type"], "snapshot", "{s}");
        s
    }

    /// Waits for `ping -> pong`, guaranteeing `join()` has completed.
    async fn barrier(&mut self) {
        self.send(&json!({"type": "ping"})).await;
        assert_eq!(self.recv().await, json!({"type": "pong"}));
    }

    /// Reads until the server's close frame, asserting no `snapshot` frame arrives first.
    async fn closed_without_snapshot(&mut self) -> (u16, String) {
        loop {
            let m = tokio::time::timeout(WAIT, self.ws.next())
                .await
                .expect("no close within 5 s");
            match m {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    assert_ne!(v["type"], "snapshot", "unexpected snapshot: {v}");
                }
                Some(Ok(Message::Close(Some(f)))) => {
                    return (u16::from(f.code), f.reason.to_string())
                }
                Some(Ok(Message::Close(None))) | None | Some(Err(_)) => {
                    return (1005, String::new())
                }
                Some(Ok(_)) => continue,
            }
        }
    }

    /// Sends `hello` and asserts the first non-empty-presence frame is `snapshot` (no `perm`).
    async fn hello_no_perm(&mut self, last_seq: Option<i64>) -> Value {
        self.send(&json!({"type": "hello", "protocol": 1, "lastSeq": last_seq}))
            .await;
        loop {
            let v = self.recv().await;
            assert_ne!(v["type"], "perm", "unexpected perm frame: {v}");
            if !(v["type"] == "presence" && v["peers"] == json!([])) {
                assert_eq!(v["type"], "snapshot", "{v}");
                return v;
            }
        }
    }
}

fn rect(id: &str, version: i64, nonce: i64) -> Value {
    json!({"id": id, "type": "rectangle", "x": 1, "y": 2, "width": 10, "height": 10,
           "version": version, "versionNonce": nonce, "index": "a0", "isDeleted": false})
}

fn ops(op: &str, elements: Vec<Value>) -> Value {
    json!({"type": "ops", "clientOpId": op, "elements": elements})
}

/// Compares a received message with the fixture's: same keys, equal values; `<uuid...>`
/// placeholders bind to (or must equal) real ids; key order is ignored.
fn same(app: &mut TestApp, want: &Value, got: &Value, path: &str, errs: &mut Vec<String>) {
    match (want, got) {
        (Value::String(w), Value::String(g)) if w.starts_with("<uuid") && w.ends_with('>') => {
            let key = w[1..w.len() - 1].to_owned();
            match app.ids.get(&key) {
                Some(id) if id != g => errs.push(format!("{path}: {g} is not {key}={id}")),
                Some(_) => {}
                None => {
                    app.ids.insert(key, g.clone());
                }
            }
        }
        (Value::Number(w), Value::Number(g)) => {
            if w.as_f64() != g.as_f64() {
                errs.push(format!("{path}: {g} != {w}"));
            }
        }
        (Value::Object(w), Value::Object(g)) => {
            for k in w.keys().filter(|k| !g.contains_key(*k)) {
                errs.push(format!("{path}: missing {k}"));
            }
            for k in g.keys().filter(|k| !w.contains_key(*k)) {
                errs.push(format!("{path}: unexpected {k}"));
            }
            for (k, wv) in w {
                if let Some(gv) = g.get(k) {
                    same(app, wv, gv, &format!("{path}.{k}"), errs);
                }
            }
        }
        (Value::Array(w), Value::Array(g)) => {
            if w.len() != g.len() {
                errs.push(format!("{path}: {} items, want {}", g.len(), w.len()));
            }
            for (i, (wv, gv)) in w.iter().zip(g).enumerate() {
                same(app, wv, gv, &format!("{path}[{i}]"), errs);
            }
        }
        _ => {
            if want != got {
                errs.push(format!("{path}: {got} != {want}"));
            }
        }
    }
}

fn assert_same(app: &mut TestApp, what: &str, want: &Value, got: &Value) {
    let mut errs = Vec::new();
    same(app, want, got, "$", &mut errs);
    assert!(
        errs.is_empty(),
        "{what}: differs from the fixture:\n{}\ngot: {got}",
        errs.join("\n")
    );
}

/// Frames of a transcript fixture: `(outbound?, message)` with placeholders resolved in outbound ones.
fn frames(app: &mut TestApp, name: &str) -> Vec<(bool, Value)> {
    let fx = fixture(name);
    fx["response"]["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let out = f["dir"] == "out";
            let msg = if out {
                match &f["msg"] {
                    Value::String(s) => Value::String(s.clone()),
                    m => serde_json::from_str(&app.resolve(&m.to_string())).unwrap(),
                }
            } else {
                f["msg"].clone()
            };
            (out, msg)
        })
        .collect()
}

fn expected_close(name: &str) -> (u16, String) {
    let c = &fixture(name)["response"]["close"];
    (
        c["code"].as_u64().unwrap() as u16,
        c["reason"].as_str().unwrap().to_owned(),
    )
}

/// Replays one single-client transcript: outbound frames are sent, inbound ones compared in order
/// (empty presence broadcasts are timing-dependent and skipped), then the close is checked.
async fn replay(app: &mut TestApp, c: &mut Client, name: &str) {
    for (out, msg) in frames(app, name) {
        if out {
            match msg {
                // "<ping frame padded to 1.1 MB>": a valid ping, whitespace-padded past the 1 MiB cap.
                Value::String(s) if s.starts_with("<ping frame padded") => {
                    c.send_text(format!("{{\"type\":\"ping\"}}{}", " ".repeat(1_100_000)))
                        .await
                }
                Value::String(s) => c.send_text(s).await,
                m => c.send(&m).await,
            }
        } else if !(msg["type"] == "presence" && msg["peers"] == json!([])) {
            let got = c.recv_main().await;
            assert_same(app, name, &msg, &got);
        }
    }
    let (code, reason) = expected_close(name);
    if code != 1005 {
        assert_eq!(c.closed().await, (code, reason), "{name}: close");
    }
}

fn session_headers(app: &TestApp) -> Vec<(&'static str, String)> {
    vec![
        ("origin", ORIGIN.to_owned()),
        (
            "cookie",
            format!("cboard_session={}", app.cookie.clone().unwrap()),
        ),
    ]
}

fn fast() -> SyncOptions {
    SyncOptions {
        hello_timeout: Duration::from_millis(300),
        permission_poll: Duration::from_millis(50),
        presence_interval: Duration::from_millis(20),
        ..SyncOptions::default()
    }
}

async fn app_with(opts: SyncOptions) -> (TestApp, SocketAddr) {
    let mut app = TestApp::with_config(|cfg| cfg.board_sync = opts);
    app.login().await;
    let addr = app.serve().await;
    (app, addr)
}

#[tokio::test]
async fn ws_transcripts_owner_project() {
    let (mut app, addr) = app_with(fast()).await;
    let project = app.project("Golden").await;
    let (human, ai) = app.boards_of(&project);
    app.bind("human-board", &human);
    app.bind("ai-board", &ai);
    let h = session_headers(&app);

    let mut c = connect(addr, &human, &h).await;
    replay(&mut app, &mut c, "ws/hello-ops-ack").await;
    drop(c);

    // lastSeq 0: only the rows after it; the non-member side is refused.
    let mut c = connect(addr, &human, &h).await;
    replay(&mut app, &mut c, "ws/two-clients-owner-side").await;
    let other = app.other_user("Other");
    let (_, foreign, _) = app.project_of(&other, "Private", "private");
    let mut b = connect(addr, &foreign, &h).await;
    for (out, msg) in frames(&mut app, "ws/two-clients-nonmember-side") {
        if out {
            let _ = b.ws.send(Message::Text(msg.to_string().into())).await;
        }
    }
    assert_eq!(
        b.closed().await,
        expected_close("ws/two-clients-nonmember-side")
    );

    let mut c = connect(addr, &ai, &h).await;
    replay(&mut app, &mut c, "ws/ai-board-human-edit").await;
}

#[tokio::test]
async fn ws_transcripts_seed_board_convergence_and_errors() {
    let (mut app, addr) = app_with(fast()).await;
    let seed = app.project("Seed").await;
    let (board, _) = app.boards_of(&seed);
    app.bind("seed-human-board", &board);
    let user = app.user.clone();
    app.bind("editor", &user);
    let h = session_headers(&app);

    // Two clients: deltas to the other socket, presence relayed, a same-version tie bumped.
    // Connect `b` after `a`'s hello completes so `b` does not sit idle against the 300 ms
    // hello_timeout while `a` runs its initial SQLite snapshot reads under parallel test load.
    let fa = frames(&mut app, "ws/convergence-client-a");
    let fb = frames(&mut app, "ws/convergence-client-b");
    let mut a = connect(addr, &board, &h).await;
    a.send(&fa[0].1).await;
    assert_same(&mut app, "A snapshot", &fa[1].1, &a.recv_main().await);
    let mut b = connect(addr, &board, &h).await;
    b.send(&fb[0].1).await;
    assert_same(&mut app, "B snapshot", &fb[1].1, &b.recv_main().await);
    a.send(&fa[2].1).await;
    assert_same(&mut app, "A ack a-1", &fa[3].1, &a.recv_main().await);
    assert_same(&mut app, "B delta conv-a", &fb[2].1, &b.recv_main().await);
    b.send(&fb[3].1).await;
    assert_same(&mut app, "B ack b-1", &fb[4].1, &b.recv_main().await);
    assert_same(&mut app, "A delta conv-b", &fa[4].1, &a.recv_main().await);
    b.send(&fb[5].1).await;
    assert_same(&mut app, "A presence", &fa[5].1, &a.recv_main().await);
    b.send(&fb[6].1).await;
    assert_same(
        &mut app,
        "A presence cleared",
        &fa[6].1,
        &a.recv_main().await,
    );
    a.send(&fa[7].1).await;
    assert_same(&mut app, "A ack a-2 (tie)", &fa[8].1, &a.recv_main().await);
    assert_same(&mut app, "B delta tie", &fb[9].1, &b.recv_main().await);
    drop((a, b));

    for name in [
        "ws/second-hello",
        "ws/element-too-large",
        "ws/frame-too-large",
        "ws/bad-frame",
        "ws/wrong-protocol",
    ] {
        let mut c = connect(addr, &board, &h).await;
        replay(&mut app, &mut c, name).await;
    }

    // The local user as a viewer of its own seed project (membership edited in the table).
    app.set_role(&seed, &user, Some("viewer"));
    let mut c = connect(addr, &board, &h).await;
    replay(&mut app, &mut c, "ws/viewer-read-only").await;
    app.set_role(&seed, &user, Some("owner"));

    // Role change pushes perm, ops are then refused read_only, removal closes 4403 without an ack.
    let mut c = connect(addr, &board, &h).await;
    let s = c.hello(None).await;
    assert_eq!(s["mode"], "edit");
    app.set_role(&seed, &user, Some("viewer"));
    assert_eq!(c.recv_main().await, json!({"type": "perm", "mode": "read"}));
    let f = frames(&mut app, "ws/role-change-then-revoke");
    c.send(&f[4].1).await;
    // The capture's board was at seq 69 (after the rate-limit run); this one is at 3.
    let mut want = f[5].1.clone();
    want["seq"] = json!(3);
    assert_same(&mut app, "after-demote", &want, &c.recv_main().await);
    app.set_role(&seed, &user, None);
    c.send(&ops("after-revoke", vec![rect("x", 1, 1)])).await;
    assert_eq!(
        c.closed().await,
        expected_close("ws/role-change-then-revoke")
    );
    app.set_role(&seed, &user, Some("owner"));

    // Archived project: the owner's socket is read-only.
    let r = app
        .post(&format!("/v1/projects/{seed}/archive"), json!({}))
        .await;
    assert_eq!(r.status, 200);
    let f = frames(&mut app, "ws/archived-degrades-to-read");
    let mut c = connect(addr, &board, &h).await;
    let s = c.hello(None).await;
    assert_eq!(
        (s["mode"].clone(), s["seq"].clone()),
        (json!("read"), json!(3))
    );
    c.send(&f[2].1).await;
    let mut want = f[3].1.clone();
    want["seq"] = json!(3);
    assert_same(&mut app, "archived ops", &want, &c.recv_main().await);
}

#[tokio::test]
async fn ws_refusals_close_with_codes() {
    let (mut app, addr) = app_with(fast()).await;
    let mine = app.project("Mine").await;
    let (board, _) = app.boards_of(&mine);
    app.bind("seed-human-board", &board);
    let other = app.other_user("Other");
    let (_, public_board, _) = app.project_of(&other, "Public", "public");
    app.bind("public-human-board", &public_board);
    let h = session_headers(&app);
    let origin = vec![("origin", ORIGIN.to_owned())];

    let mut c = connect(addr, &public_board, &origin).await;
    replay(&mut app, &mut c, "ws/anonymous-public-read").await;
    let mut c = connect(addr, &board, &origin).await;
    replay(&mut app, &mut c, "ws/anonymous-private-denied").await;

    let missing = cboard_core::ids::Id::new_v7().to_string();
    let mut c = connect(addr, &missing, &h).await;
    replay(&mut app, &mut c, "ws/board-not-found").await;
    let mut c = connect(addr, "not-a-uuid", &h).await;
    assert_eq!(c.closed().await, (4404, "no_access".into()));

    let bad = vec![
        ("origin", ORIGIN.to_owned()),
        ("cookie", "cboard_session=v1.forged.x".to_owned()),
    ];
    let mut c = connect(addr, &board, &bad).await;
    replay(&mut app, &mut c, "ws/invalid-session").await;

    let mut evil = h.clone();
    evil[0].1 = "http://evil.example".into();
    let mut c = connect(addr, &board, &evil).await;
    replay(&mut app, &mut c, "ws/bad-origin").await;

    let mut agent = h.clone();
    agent.push(("authorization", "Bearer cbp_x".into()));
    let mut c = connect(addr, &board, &agent).await;
    assert_eq!(c.closed().await, (4403, "agent".into()));

    // Binary frames and ops before hello are protocol errors.
    let mut c = connect(addr, &board, &h).await;
    c.ws.send(Message::Binary(vec![1, 2, 3].into()))
        .await
        .unwrap();
    assert_eq!(c.closed().await, (4400, "binary_frame".into()));
    let mut c = connect(addr, &board, &h).await;
    c.send(&ops("early", vec![rect("e", 1, 1)])).await;
    assert_eq!(c.closed().await, (4400, "hello_required".into()));

    // No hello within the timeout (300 ms here, 10 s by default): 4408, pings still answered.
    let mut c = connect(addr, &board, &h).await;
    replay(&mut app, &mut c, "ws/ops-before-hello").await;
}

#[tokio::test]
async fn ws_session_expiry_closes_4401() {
    let (app, addr) = app_with(fast()).await;
    let mut app = app;
    let p = app.project("Expiring").await;
    let (board, _) = app.boards_of(&p);
    let mut c = connect(addr, &board, &session_headers(&app)).await;
    c.hello(None).await;
    app.advance_secs(9 * 3600);
    assert_eq!(c.closed().await, (4401, "session_expired".into()));
}

#[tokio::test]
async fn ws_rate_limits() {
    // Ops: 3 batches of burst, then every element rejected rate_limited, nothing written.
    let (mut app, addr) = app_with(SyncOptions {
        ops_rate: Rate {
            per_second: 0.001,
            burst: 3.0,
        },
        ..fast()
    })
    .await;
    let p = app.project("Rates").await;
    let (board, _) = app.boards_of(&p);
    let h = session_headers(&app);
    let mut c = connect(addr, &board, &h).await;
    c.hello(None).await;
    for i in 1..=5 {
        c.send(&ops(
            &format!("rl-{i}"),
            vec![rect(&format!("rl-{i}"), 1, 1)],
        ))
        .await;
    }
    for i in 1..=5 {
        let ack = c.recv_main().await;
        assert_eq!(ack["clientOpId"], format!("rl-{i}"));
        if i <= 3 {
            assert_eq!(ack["accepted"].as_array().unwrap().len(), 1, "{ack}");
            assert_eq!(ack["seq"], i);
        } else {
            assert_eq!(
                ack["rejected"],
                json!([{"id": format!("rl-{i}"), "reason": "rate_limited", "current": null}])
            );
            assert_eq!(ack["seq"], 3);
        }
    }
    let mut d = connect(addr, &board, &h).await;
    assert_eq!(d.hello(None).await["elements"].as_array().unwrap().len(), 3);

    // Frames of any type over the rate: close 4429.
    let (app2, addr2) = app_with(SyncOptions {
        message_rate: Rate {
            per_second: 0.001,
            burst: 5.0,
        },
        ..fast()
    })
    .await;
    let mut app2 = app2;
    let p = app2.project("Frames").await;
    let (board, _) = app2.boards_of(&p);
    let mut c = connect(addr2, &board, &session_headers(&app2)).await;
    for _ in 0..8 {
        let _ = c.ws.send(Message::Text(r#"{"type":"ping"}"#.into())).await;
    }
    assert_eq!(c.closed().await, (4429, "rate_limited".into()));

    // More pending frames than allowed: close 4429 queue_full (fixture ws/rate-limit-frames).
    let (app3, addr3) = app_with(SyncOptions {
        max_pending: 2,
        ..fast()
    })
    .await;
    let mut app3 = app3;
    let p = app3.project("Queue").await;
    let (board, _) = app3.boards_of(&p);
    let mut c = connect(addr3, &board, &session_headers(&app3)).await;
    c.hello(None).await;
    let flood: Vec<Value> = (0..150).map(|i| rect(&format!("q{i}"), 1, 1)).collect();
    for i in 0..40 {
        if c.ws
            .send(Message::Text(
                ops(&format!("q-{i}"), flood.clone()).to_string().into(),
            ))
            .await
            .is_err()
        {
            break;
        }
    }
    let close = expected_close("ws/rate-limit-frames");
    assert_eq!(c.closed().await, close);
}

#[tokio::test]
async fn ws_human_beats_agent_and_agent_rows_reach_sockets() {
    let mut app = TestApp::with_config(|cfg| cfg.board_sync = fast());
    app.login().await;
    let p = app.project("Agents").await;
    let (_, ai) = app.boards_of(&p);
    let (router, state) = (app.router.clone(), app.state.clone().unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let h = session_headers(&app);
    let agent = cboard_core::ids::Id::new_v7().to_string();
    let write_agent = |id: &str, version: i64, nonce: i64| {
        let (ai, agent, id) = (ai.clone(), agent.clone(), id.to_owned());
        app.db
            .write(|c| {
                cboard_storage::boards::write_agent_element(
                    c,
                    &ai,
                    &agent,
                    &id,
                    version,
                    nonce,
                    Some("a0"),
                    false,
                    &rect(&id, version, nonce),
                )
            })
            .unwrap()
    };
    // Connect `b` after `a`'s hello completes so `b` does not sit idle against the 300 ms
    // hello_timeout while `a` runs its initial SQLite snapshot reads under parallel test load.
    let mut a = connect(addr, &ai, &h).await;
    a.hello(None).await;
    let mut b = connect(addr, &ai, &h).await;
    b.hello(None).await;

    // An agent row written outside the sockets reaches them as one delta.
    assert_eq!(write_agent("ag-1", 1, 5), 1);
    cboard_server::ws::notify_board_changed(&state, &ai).await;
    for c in [&mut a, &mut b] {
        let d = c.recv_main().await;
        assert_eq!(d["type"], "delta");
        assert_eq!(d["seq"], 1);
        assert_eq!(
            d["meta"]["ag-1"],
            json!({"authorKind": "agent", "lastEditorKind": "agent", "seq": 1})
        );
    }

    // Exact tie: the human edit wins and is stored one version up; the agent stays the author.
    a.send(&ops("tie", vec![rect("ag-1", 1, 9)])).await;
    let ack = a.recv_main().await;
    assert_eq!(ack["accepted"][0]["id"], "ag-1");
    assert_eq!(ack["accepted"][0]["version"], 2);
    assert_eq!(ack["accepted"][0]["element"]["version"], 2);
    assert_eq!(ack["accepted"][0]["element"]["versionNonce"], 9);
    let d = b.recv_main().await;
    assert_eq!(
        d["meta"]["ag-1"],
        json!({"authorKind": "agent", "lastEditorKind": "human", "seq": 2})
    );

    // A row the agent wrote before the human's batch travels to the writer as a delta, before its ack.
    write_agent("ag-2", 1, 3);
    a.send(&ops("mine", vec![rect("h-1", 1, 1)])).await;
    let d = a.recv_main().await;
    assert_eq!(
        (d["type"].clone(), d["seq"].clone()),
        (json!("delta"), json!(4))
    );
    assert_eq!(d["elements"].as_array().unwrap().len(), 1);
    assert_eq!(d["elements"][0]["id"], "ag-2");
    let ack = a.recv_main().await;
    assert_eq!(
        (ack["type"].clone(), ack["seq"].clone()),
        (json!("ack"), json!(4))
    );
    let d = b.recv_main().await;
    assert_eq!(d["elements"].as_array().unwrap().len(), 2, "{d}");
}

/// Regression guard for #307: permission checks cycling every 1 ms while the hello is pending must
/// not hold the hello past `hello_timeout` (300 ms). A guard, not a reproduction: it also passes
/// on the pre-fix code on an idle machine, where the flake needs a starved blocking pool.
#[tokio::test]
async fn ws_hello_is_handled_while_permission_checks_cycle() {
    let (mut app, addr) = app_with(SyncOptions {
        permission_poll: Duration::from_millis(1),
        ..fast()
    })
    .await;
    let project = app.project("Poll").await;
    let (board, _) = app.boards_of(&project);
    let h = session_headers(&app);
    // Several sockets keep the per-call read connections busy, so checks pile up as under load.
    let mut clients = Vec::new();
    for _ in 0..8 {
        clients.push(connect(addr, &board, &h).await);
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    for c in &mut clients {
        c.send(&json!({"type": "hello", "protocol": 1, "lastSeq": null}))
            .await;
    }
    for c in &mut clients {
        let s = c.recv_main().await;
        assert_eq!(s["type"], "snapshot", "{s}");
        assert_eq!(s["mode"], "edit", "{s}");
    }
}

#[tokio::test]
async fn ws_hello_revoked_and_expired_between_connect_and_hello() {
    let (mut app, addr) = app_with(SyncOptions {
        permission_poll: Duration::from_secs(60),
        hello_timeout: Duration::from_secs(5),
        ..fast()
    })
    .await;
    let p = app.project("HelloRevoke").await;
    let (board, _) = app.boards_of(&p);
    let user = app.user.clone();
    let h = session_headers(&app);

    // (a) Revoked between connect/join and hello -> 4403 permission_revoked, no snapshot.
    let mut c = connect(addr, &board, &h).await;
    c.barrier().await;
    app.set_role(&p, &user, None);
    c.send(&json!({"type": "hello", "protocol": 1, "lastSeq": null}))
        .await;
    assert_eq!(
        c.closed_without_snapshot().await,
        (4403, "permission_revoked".into())
    );
    app.set_role(&p, &user, Some("owner"));

    // (b) Session expired between connect/join and hello -> 4401 session_expired, no snapshot.
    let mut c = connect(addr, &board, &h).await;
    c.barrier().await;
    app.advance_secs(9 * 3600);
    c.send(&json!({"type": "hello", "protocol": 1, "lastSeq": null}))
        .await;
    assert_eq!(
        c.closed_without_snapshot().await,
        (4401, "session_expired".into())
    );
}

#[tokio::test]
async fn ws_hello_role_change_and_archive_between_connect_and_hello_no_stray_perm() {
    let (mut app, addr) = app_with(SyncOptions {
        permission_poll: Duration::from_secs(60),
        hello_timeout: Duration::from_secs(5),
        ..fast()
    })
    .await;
    let p = app.project("HelloPerm").await;
    let (board, _) = app.boards_of(&p);
    let user = app.user.clone();
    let h = session_headers(&app);

    // (a) Demoted owner -> viewer before hello: snapshot mode=read, no perm, ops refused read_only.
    let mut c = connect(addr, &board, &h).await;
    c.barrier().await;
    app.set_role(&p, &user, Some("viewer"));
    let s = c.hello_no_perm(None).await;
    assert_eq!(s["mode"], "read", "{s}");
    c.send(&ops("demoted", vec![rect("d-1", 1, 1)])).await;
    let ack = c.recv_main().await;
    assert_eq!(ack["rejected"][0]["reason"], "read_only", "{ack}");
    drop(c);

    // (b) Promoted viewer -> owner before hello: snapshot mode=edit, no perm, ops accepted.
    let mut c = connect(addr, &board, &h).await;
    c.barrier().await;
    app.set_role(&p, &user, Some("owner"));
    let s = c.hello_no_perm(None).await;
    assert_eq!(s["mode"], "edit", "{s}");
    c.send(&ops("promoted", vec![rect("p-1", 1, 1)])).await;
    let ack = c.recv_main().await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 1, "{ack}");
    drop(c);

    // (c) Archived project before hello: snapshot mode=read, no perm.
    let mut c = connect(addr, &board, &h).await;
    c.barrier().await;
    let r = app
        .post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    assert_eq!(r.status, 200);
    let s = c.hello_no_perm(None).await;
    assert_eq!(s["mode"], "read", "{s}");
}

#[tokio::test]
async fn ws_hello_last_seq_boundaries_and_uppercase_board_id() {
    let (mut app, addr) = app_with(SyncOptions {
        permission_poll: Duration::from_secs(60),
        hello_timeout: Duration::from_secs(5),
        ..fast()
    })
    .await;
    let p = app.project("HelloSeq").await;
    let (board, _) = app.boards_of(&p);
    let h = session_headers(&app);

    // Seed 3 ops: seq 1 (e1), seq 2 (e2), seq 3 (e1 tombstone).
    let mut seed = connect(addr, &board, &h).await;
    seed.hello(None).await;
    let mut tomb = rect("e1", 2, 2);
    tomb["isDeleted"] = json!(true);
    for (op_id, el, want_seq) in [
        ("s-1", rect("e1", 1, 1), 1),
        ("s-2", rect("e2", 1, 1), 2),
        ("s-3", tomb, 3),
    ] {
        seed.send(&ops(op_id, vec![el])).await;
        let ack = seed.recv_main().await;
        assert_eq!(ack["seq"], want_seq, "{ack}");
    }
    drop(seed);

    // (a) lastSeq=1 -> seq 3, 2 elements in ascending seq order (seq 2 then seq 3 tombstone).
    let mut c = connect(addr, &board, &h).await;
    let s = c.hello(Some(1)).await;
    assert_eq!(s["seq"], 3, "{s}");
    let els = s["elements"].as_array().unwrap();
    assert_eq!(els.len(), 2, "{s}");
    assert_eq!(els[0]["id"], "e2");
    assert_eq!(els[0]["isDeleted"], false);
    assert_eq!(els[1]["id"], "e1");
    assert_eq!(els[1]["isDeleted"], true);
    assert_eq!(s["meta"]["e2"]["seq"], 2);
    assert_eq!(s["meta"]["e1"]["seq"], 3);
    drop(c);

    // (b) lastSeq=3 -> seq 3, empty elements and meta.
    let mut c = connect(addr, &board, &h).await;
    let s = c.hello(Some(3)).await;
    assert_eq!(s["seq"], 3, "{s}");
    assert_eq!(s["elements"], json!([]));
    assert_eq!(s["meta"], json!({}));
    drop(c);

    // (c) lastSeq=99 (ahead of board) -> seq 3, full scene fallback.
    let mut c = connect(addr, &board, &h).await;
    let s = c.hello(Some(99)).await;
    assert_eq!(s["seq"], 3, "{s}");
    let els = s["elements"].as_array().unwrap();
    assert_eq!(els.len(), 2, "{s}");
    assert_eq!(els[0]["id"], "e2");
    assert_eq!(els[1]["id"], "e1");
    assert_eq!(els[1]["isDeleted"], true);
    drop(c);

    // (d) Uppercase board id is echoed verbatim and resolves to the same board.
    let upper = board.to_ascii_uppercase();
    let mut c = connect(addr, &upper, &h).await;
    let s = c.hello(None).await;
    assert_eq!(s["boardId"], upper, "{s}");
    assert_eq!(s["seq"], 3, "{s}");
    assert_eq!(s["elements"].as_array().unwrap().len(), 2, "{s}");
}

#[tokio::test]
async fn ws_hello_room_cursor_init_and_no_clobber_by_second_socket() {
    let mut app = TestApp::with_config(|cfg| {
        cfg.board_sync = SyncOptions {
            permission_poll: Duration::from_secs(60),
            hello_timeout: Duration::from_secs(5),
            ..fast()
        };
    });
    app.login().await;
    let p = app.project("HelloCursor").await;
    let (_, ai) = app.boards_of(&p);
    let (router, state) = (app.router.clone(), app.state.clone().unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let h = session_headers(&app);
    let agent = cboard_core::ids::Id::new_v7().to_string();
    let write_agent = |id: &str, version: i64, nonce: i64| {
        let (ai, agent, id) = (ai.clone(), agent.clone(), id.to_owned());
        app.db
            .write(|c| {
                cboard_storage::boards::write_agent_element(
                    c,
                    &ai,
                    &agent,
                    &id,
                    version,
                    nonce,
                    Some("a0"),
                    false,
                    &rect(&id, version, nonce),
                )
            })
            .unwrap()
    };

    // (a) Cold-room init on non-empty board: ag-init written while no sockets are open.
    assert_eq!(write_agent("ag-init", 1, 1), 1);
    let mut a = connect(addr, &ai, &h).await;
    let s = a.hello(None).await;
    assert_eq!(s["seq"], 1, "{s}");
    assert_eq!(s["elements"].as_array().unwrap().len(), 1, "{s}");
    assert_eq!(s["elements"][0]["id"], "ag-init");

    // Must NOT emit a duplicate delta for ag-init; the next delta A sees must be seq 2 (ag-2).
    cboard_server::ws::notify_board_changed(&state, &ai).await;
    assert_eq!(write_agent("ag-2", 1, 2), 2);
    cboard_server::ws::notify_board_changed(&state, &ai).await;
    let d = a.recv_main().await;
    assert_eq!(d["type"], "delta", "{d}");
    assert_eq!(d["seq"], 2, "{d}");
    assert_eq!(d["elements"].as_array().unwrap().len(), 1, "{d}");
    assert_eq!(d["elements"][0]["id"], "ag-2");

    // (b) Second socket hello must NOT clobber room cursor.
    assert_eq!(write_agent("ag-unflushed", 1, 3), 3);
    let mut b = connect(addr, &ai, &h).await;
    let sb = b.hello(None).await;
    assert_eq!(sb["seq"], 3, "{sb}");
    assert!(
        sb["elements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == "ag-unflushed"),
        "{sb}"
    );
    cboard_server::ws::notify_board_changed(&state, &ai).await;
    let da = a.recv_main().await;
    assert_eq!(da["type"], "delta", "{da}");
    assert_eq!(da["seq"], 3, "{da}");
    assert_eq!(da["elements"].as_array().unwrap().len(), 1, "{da}");
    assert_eq!(da["elements"][0]["id"], "ag-unflushed");
}

#[tokio::test]
async fn ws_hello_pre_hello_presence_ignored_and_pre_join_edge_cases() {
    let (mut app, addr) = app_with(fast()).await;
    let p = app.project("HelloEdges").await;
    let (board, _) = app.boards_of(&p);
    let h = session_headers(&app);

    // (a) Valid presence before hello is silently ignored; socket stays alive for ping/pong until hello_timeout.
    let mut c = connect(addr, &board, &h).await;
    c.send(&json!({
        "type": "presence",
        "pointer": {"x": 1, "y": 2},
        "selection": [],
        "tool": "select"
    }))
    .await;
    c.barrier().await;
    assert_eq!(c.closed().await, (4408, "hello_timeout".into()));

    // (b) Plain HTTP GET /ws/boards/<id> returns HTTP 404.
    let r = app.get(&format!("/ws/boards/{board}")).await;
    assert_eq!(r.status, 404);

    // (c) Duplicated cboard_session cookie closes 4401 session.
    let tok = app.cookie.clone().unwrap();
    let dup = vec![
        ("origin", ORIGIN.to_owned()),
        (
            "cookie",
            format!("cboard_session={tok}; cboard_session={tok}"),
        ),
    ];
    let mut c = connect(addr, &board, &dup).await;
    assert_eq!(c.closed().await, (4401, "session".into()));

    // (d) Anonymous on missing board closes 4401 no_access.
    let missing = cboard_core::ids::Id::new_v7().to_string();
    let mut c = connect(addr, &missing, &[("origin", ORIGIN.to_owned())]).await;
    assert_eq!(c.closed().await, (4401, "no_access".into()));

    // (e) Authorization + bad Origin closes 4403 agent (precedence).
    let mut c = connect(
        addr,
        &board,
        &[
            ("origin", "http://evil.example".to_owned()),
            ("authorization", "Bearer cbp_x".to_owned()),
        ],
    )
    .await;
    assert_eq!(c.closed().await, (4403, "agent".into()));
}
