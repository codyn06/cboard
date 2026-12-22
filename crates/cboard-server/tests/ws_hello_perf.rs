//! Release-mode timing baseline for the WebSocket `hello` handshake:
//! `cargo test --release -p cboard-server --test ws_hello_perf -- --ignored --nocapture`.
//! Prints min / median / p95 / max (ms) and asserts no timing, so it never flakes in CI.

mod common;

use cboard_core::{board::WireElement, seams::Clock};
use cboard_server::ws::SyncOptions;
use cboard_storage::boards::{self, ApplyResult};
use common::{TestApp, ORIGIN};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    MaybeTlsStream, WebSocketStream,
};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const WAIT: Duration = Duration::from_secs(10);
const BG_PROJECTS: usize = 5;
const TARGET_ELEMENTS: usize = 200;
const BATCH_SIZE: usize = 50;

fn perf_opts() -> SyncOptions {
    SyncOptions {
        hello_timeout: Duration::from_secs(10),
        permission_poll: Duration::from_secs(60),
        presence_interval: Duration::from_millis(50),
        ..SyncOptions::default()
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

async fn connect(addr: SocketAddr, board: &str, headers: &[(&'static str, String)]) -> Socket {
    let mut req = format!("ws://{addr}/ws/boards/{board}")
        .into_client_request()
        .unwrap();
    for (k, v) in headers {
        req.headers_mut()
            .insert(*k, HeaderValue::from_str(v).unwrap());
    }
    let (ws, _) = connect_async(req).await.unwrap();
    ws
}

async fn send_json(ws: &mut Socket, v: &Value) {
    ws.send(Message::Text(v.to_string().into())).await.unwrap();
}

async fn recv_pong(ws: &mut Socket) {
    loop {
        let m = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("no pong within 10 s")
            .expect("socket ended")
            .expect("socket error");
        match m {
            Message::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                assert_eq!(v["type"], "pong", "{v}");
                return;
            }
            Message::Close(f) => panic!("closed before pong: {f:?}"),
            _ => continue,
        }
    }
}

async fn recv_snapshot(ws: &mut Socket) -> Value {
    loop {
        let m = tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("no snapshot within 10 s")
            .expect("socket ended")
            .expect("socket error");
        match m {
            Message::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["type"] == "presence" && v["peers"] == json!([]) {
                    continue;
                }
                assert_eq!(v["type"], "snapshot", "{v}");
                return v;
            }
            Message::Close(f) => panic!("closed before snapshot: {f:?}"),
            _ => continue,
        }
    }
}

fn wire_rect(i: usize) -> WireElement {
    let id = format!("rect-{i:04}");
    let x = ((i % 20) * 140) as f64;
    let y = ((i / 20) * 90) as f64;
    let v = json!({
        "id": id,
        "type": "rectangle",
        "x": x,
        "y": y,
        "width": 120,
        "height": 64,
        "angle": 0,
        "strokeColor": "#1e1e1e",
        "backgroundColor": "#a5d8ff",
        "fillStyle": "solid",
        "strokeWidth": 2,
        "opacity": 100,
        "version": 1,
        "versionNonce": 1000 + i as i64,
        "index": format!("a{i:04}"),
        "isDeleted": false,
    });
    let data = v.as_object().unwrap().clone();
    WireElement {
        id,
        version: 1,
        version_nonce: 1000 + i as i64,
        index: Some(format!("a{i:04}")),
        is_deleted: false,
        data,
    }
}

/// Seeds 5 background projects + 1 target project whose human board has 200 elements.
async fn build_fixture() -> (TestApp, SocketAddr, String, String, u64) {
    let mut app = TestApp::with_config(|cfg| cfg.board_sync = perf_opts());
    app.login().await;
    for i in 0..BG_PROJECTS {
        let _ = app.project(&format!("Background {i}")).await;
    }
    let project = app.project("PerfTarget").await;
    let (board, _) = app.boards_of(&project);
    let user = app.user.clone();
    let key = board.to_ascii_lowercase();
    let now = app.clock.now();

    app.db
        .write(|conn| {
            for start in (0..TARGET_ELEMENTS).step_by(BATCH_SIZE) {
                let end = (start + BATCH_SIZE).min(TARGET_ELEMENTS);
                let batch: Vec<WireElement> = (start..end).map(wire_rect).collect();
                let op_id = format!("seed-{start}");
                match boards::apply_ops(conn, now, &key, &user, &op_id, &batch)? {
                    ApplyResult::Applied { .. } => {}
                    ApplyResult::Refused { mode } => {
                        panic!("seed refused with mode {mode:?}");
                    }
                }
            }
            Ok::<(), cboard_storage::DbError>(())
        })
        .unwrap();

    let db_path = app.dir.path().join("t.db");
    let db_bytes = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    let addr = app.serve().await;
    (app, addr, board, user, db_bytes)
}

#[derive(Clone, Copy)]
struct Stats {
    min: f64,
    median: f64,
    p95: f64,
    max: f64,
}

fn stats(samples: &[f64]) -> Stats {
    assert!(!samples.is_empty());
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = s.len();
    let min = s[0];
    let max = s[n - 1];
    let median = if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    };
    let p95_idx = ((0.95 * n as f64).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    let p95 = s[p95_idx];
    Stats {
        min,
        median,
        p95,
        max,
    }
}

fn print_stats(label: &str, samples: &[f64]) -> Stats {
    let st = stats(samples);
    println!(
        "  {label:<34} n={:<3} min={:6.3} ms  med={:6.3} ms  p95={:6.3} ms  max={:6.3} ms",
        samples.len(),
        st.min,
        st.median,
        st.p95,
        st.max
    );
    st
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing report, run with --release --ignored --nocapture"]
async fn ws_hello_perf_baseline() {
    // Fixture metadata from one representative DB.
    let (app, addr, board, user, db_bytes) = build_fixture().await;
    let (elem_count, board_seq): (i64, i64) = {
        let conn = app.db.reader().unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM whiteboard_elements WHERE board_id = ?1",
                [&board.to_ascii_lowercase()],
                |r| r.get(0),
            )
            .unwrap();
        let seq = boards::board_seq(&conn, &board.to_ascii_lowercase()).unwrap();
        (count, seq)
    };
    println!("=== ws_hello_perf baseline ===");
    println!(
        "fixture: bg_projects={BG_PROJECTS}, elements={elem_count}, seq={board_seq}, db_size={:.1} KiB",
        db_bytes as f64 / 1024.0
    );

    // Scenario A — Cold-room, cold-DB-file (5 runs each for split and combined).
    println!("\n[Scenario A] Cold-room, cold-DB-file (5 runs)");
    let (mut a_pong, mut a_snap, mut a_total) = (vec![], vec![], vec![]);
    for _ in 0..5 {
        let (capp, caddr, cboard, _, _) = build_fixture().await;
        let ch = session_headers(&capp);
        let t0 = Instant::now();
        let mut ws = connect(caddr, &cboard, &ch).await;
        send_json(&mut ws, &json!({"type": "ping"})).await;
        recv_pong(&mut ws).await;
        a_pong.push(t0.elapsed().as_secs_f64() * 1e3);

        let t1 = Instant::now();
        send_json(
            &mut ws,
            &json!({"type": "hello", "protocol": 1, "lastSeq": null}),
        )
        .await;
        let s = recv_snapshot(&mut ws).await;
        a_snap.push(t1.elapsed().as_secs_f64() * 1e3);
        assert_eq!(s["seq"], TARGET_ELEMENTS as i64);
        let _ = ws.close(None).await;
        drop(capp);
    }
    for _ in 0..5 {
        let (capp, caddr, cboard, _, _) = build_fixture().await;
        let ch = session_headers(&capp);
        let t0 = Instant::now();
        let mut ws = connect(caddr, &cboard, &ch).await;
        send_json(
            &mut ws,
            &json!({"type": "hello", "protocol": 1, "lastSeq": null}),
        )
        .await;
        let s = recv_snapshot(&mut ws).await;
        a_total.push(t0.elapsed().as_secs_f64() * 1e3);
        assert_eq!(s["seq"], TARGET_ELEMENTS as i64);
        let _ = ws.close(None).await;
        drop(capp);
    }
    print_stats("connect_to_pong (join)", &a_pong);
    print_stats("hello_to_snapshot", &a_snap);
    print_stats("total_connect_plus_hello", &a_total);

    let h = session_headers(&app);

    // Scenario B — Warm-cache, cold-room (*last == None, 25 runs after 5 warmups).
    println!("\n[Scenario B] Warm-cache, cold-room (*last == None, 25 runs, 5 warmups)");
    let (mut b_pong, mut b_snap, mut b_total) = (vec![], vec![], vec![]);
    for i in 0..30 {
        let t0 = Instant::now();
        let mut ws = connect(addr, &board, &h).await;
        send_json(&mut ws, &json!({"type": "ping"})).await;
        recv_pong(&mut ws).await;
        let dt_pong = t0.elapsed().as_secs_f64() * 1e3;

        let t1 = Instant::now();
        send_json(
            &mut ws,
            &json!({"type": "hello", "protocol": 1, "lastSeq": null}),
        )
        .await;
        let s = recv_snapshot(&mut ws).await;
        let dt_snap = t1.elapsed().as_secs_f64() * 1e3;
        assert_eq!(s["seq"], TARGET_ELEMENTS as i64);
        let _ = ws.close(None).await;
        drop(ws);
        tokio::time::sleep(Duration::from_millis(5)).await;
        if i >= 5 {
            b_pong.push(dt_pong);
            b_snap.push(dt_snap);
        }
    }
    for i in 0..30 {
        let t0 = Instant::now();
        let mut ws = connect(addr, &board, &h).await;
        send_json(
            &mut ws,
            &json!({"type": "hello", "protocol": 1, "lastSeq": null}),
        )
        .await;
        let s = recv_snapshot(&mut ws).await;
        let dt = t0.elapsed().as_secs_f64() * 1e3;
        assert_eq!(s["seq"], TARGET_ELEMENTS as i64);
        let _ = ws.close(None).await;
        drop(ws);
        tokio::time::sleep(Duration::from_millis(5)).await;
        if i >= 5 {
            b_total.push(dt);
        }
    }
    print_stats("connect_to_pong (join)", &b_pong);
    print_stats("hello_to_snapshot", &b_snap);
    print_stats("total_connect_plus_hello", &b_total);

    // Scenario C — Warm-cache, warm-room (*last == Some(seq), 25 runs after 5 warmups).
    println!("\n[Scenario C] Warm-cache, warm-room (*last == Some(seq), 25 runs, 5 warmups)");
    let mut anchor = connect(addr, &board, &h).await;
    send_json(
        &mut anchor,
        &json!({"type": "hello", "protocol": 1, "lastSeq": null}),
    )
    .await;
    let _ = recv_snapshot(&mut anchor).await;

    let (mut c_pong, mut c_snap, mut c_total) = (vec![], vec![], vec![]);
    for i in 0..30 {
        let t0 = Instant::now();
        let mut ws = connect(addr, &board, &h).await;
        send_json(&mut ws, &json!({"type": "ping"})).await;
        recv_pong(&mut ws).await;
        let dt_pong = t0.elapsed().as_secs_f64() * 1e3;

        let t1 = Instant::now();
        send_json(
            &mut ws,
            &json!({"type": "hello", "protocol": 1, "lastSeq": null}),
        )
        .await;
        let s = recv_snapshot(&mut ws).await;
        let dt_snap = t1.elapsed().as_secs_f64() * 1e3;
        assert_eq!(s["seq"], TARGET_ELEMENTS as i64);
        let _ = ws.close(None).await;
        if i >= 5 {
            c_pong.push(dt_pong);
            c_snap.push(dt_snap);
        }
    }
    for i in 0..30 {
        let t0 = Instant::now();
        let mut ws = connect(addr, &board, &h).await;
        send_json(
            &mut ws,
            &json!({"type": "hello", "protocol": 1, "lastSeq": null}),
        )
        .await;
        let s = recv_snapshot(&mut ws).await;
        let dt = t0.elapsed().as_secs_f64() * 1e3;
        assert_eq!(s["seq"], TARGET_ELEMENTS as i64);
        let _ = ws.close(None).await;
        if i >= 5 {
            c_total.push(dt);
        }
    }
    let _ = anchor.close(None).await;
    drop(anchor);
    tokio::time::sleep(Duration::from_millis(10)).await;
    print_stats("connect_to_pong (join)", &c_pong);
    print_stats("hello_to_snapshot", &c_snap);
    print_stats("total_connect_plus_hello", &c_total);

    // Scenario D — Parallel contention (warm cache, 10 waves x 8 concurrent sockets).
    println!(
        "\n[Scenario D] Parallel contention (10 waves x 8 concurrent sockets = 80 handshakes)"
    );
    let (mut d_sock, mut d_wave) = (Vec::with_capacity(80), Vec::with_capacity(10));
    for _wave in 0..10 {
        let t_wave = Instant::now();
        let mut handles = Vec::with_capacity(8);
        for _ in 0..8 {
            let b = board.clone();
            let hdrs = h.clone();
            handles.push(tokio::spawn(async move {
                let t0 = Instant::now();
                let mut ws = connect(addr, &b, &hdrs).await;
                send_json(
                    &mut ws,
                    &json!({"type": "hello", "protocol": 1, "lastSeq": null}),
                )
                .await;
                let s = recv_snapshot(&mut ws).await;
                let dt = t0.elapsed().as_secs_f64() * 1e3;
                assert_eq!(s["seq"], TARGET_ELEMENTS as i64);
                (ws, dt)
            }));
        }
        let mut sockets = Vec::with_capacity(8);
        for hnd in handles {
            let (ws, dt) = hnd.await.unwrap();
            d_sock.push(dt);
            sockets.push(ws);
        }
        d_wave.push(t_wave.elapsed().as_secs_f64() * 1e3);
        for mut ws in sockets {
            let _ = ws.close(None).await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    print_stats("per_socket_connect_plus_hello", &d_sock);
    print_stats("per_wave_wall_time", &d_wave);

    // Scenario E — Isolated breakdown of the 4 blocking SQLite reader steps.
    println!("\n[Scenario E] Isolated blocking SQLite reader steps (25 runs, 5 warmups)");
    let key = board.to_ascii_lowercase();
    let db = Arc::clone(&app.db);
    let (mut e_open, mut e_join, mut e_recheck, mut e_seq, mut e_snap) =
        (vec![], vec![], vec![], vec![], vec![]);

    for i in 0..30 {
        let (db1, db2, db3, db4, db5) = (
            Arc::clone(&db),
            Arc::clone(&db),
            Arc::clone(&db),
            Arc::clone(&db),
            Arc::clone(&db),
        );
        let (k2, k3, k4, k5) = (key.clone(), key.clone(), key.clone(), key.clone());
        let (u2, u3) = (user.clone(), user.clone());

        let t = Instant::now();
        tokio::task::spawn_blocking(move || {
            let conn = db1.reader().unwrap();
            conn.execute_batch("BEGIN").unwrap();
            let _ = conn.execute_batch("COMMIT");
        })
        .await
        .unwrap();
        let dt_open = t.elapsed().as_secs_f64() * 1e3;

        let t = Instant::now();
        tokio::task::spawn_blocking(move || {
            let conn = db2.reader().unwrap();
            conn.execute_batch("BEGIN").unwrap();
            let r = boards::board_access(&conn, &k2, Some(&u2));
            let _ = conn.execute_batch("COMMIT");
            r.unwrap().unwrap()
        })
        .await
        .unwrap();
        let dt_join = t.elapsed().as_secs_f64() * 1e3;

        let t = Instant::now();
        tokio::task::spawn_blocking(move || {
            let conn = db3.reader().unwrap();
            conn.execute_batch("BEGIN").unwrap();
            let r = boards::board_access(&conn, &k3, Some(&u3));
            let _ = conn.execute_batch("COMMIT");
            r.unwrap().unwrap()
        })
        .await
        .unwrap();
        let dt_recheck = t.elapsed().as_secs_f64() * 1e3;

        let t = Instant::now();
        tokio::task::spawn_blocking(move || {
            let conn = db4.reader().unwrap();
            conn.execute_batch("BEGIN").unwrap();
            let r = boards::board_seq(&conn, &k4);
            let _ = conn.execute_batch("COMMIT");
            r.unwrap()
        })
        .await
        .unwrap();
        let dt_seq = t.elapsed().as_secs_f64() * 1e3;

        let t = Instant::now();
        tokio::task::spawn_blocking(move || {
            let conn = db5.reader().unwrap();
            conn.execute_batch("BEGIN").unwrap();
            let r = boards::snapshot(&conn, &k5, None);
            let _ = conn.execute_batch("COMMIT");
            r.unwrap()
        })
        .await
        .unwrap();
        let dt_snap = t.elapsed().as_secs_f64() * 1e3;

        if i >= 5 {
            e_open.push(dt_open);
            e_join.push(dt_join);
            e_recheck.push(dt_recheck);
            e_seq.push(dt_seq);
            e_snap.push(dt_snap);
        }
    }

    let s_open = print_stats("reader_open_only (BEGIN+COMMIT)", &e_open);
    let s_join = print_stats("step1_join_board_access", &e_join);
    let s_recheck = print_stats("step2_recheck_board_access", &e_recheck);
    let s_seq = print_stats("step3_ensure_seq", &e_seq);
    let s_snap = print_stats("step4_snapshot", &e_snap);

    let sum_4 = s_join.median + s_recheck.median + s_seq.median + s_snap.median;
    let open_4 = (s_open.median * 4.0).min(sum_4);
    let open_pct = if sum_4 > 0.0 {
        (open_4 / sum_4) * 100.0
    } else {
        0.0
    };
    println!(
        "\n  sum(step1..4) median={sum_4:.3} ms  |  4x reader_open={:.3} ms ({open_pct:.1}%)  |  actual SQL={:.3} ms ({:.1}%)",
        s_open.median * 4.0,
        (sum_4 - open_4).max(0.0),
        100.0 - open_pct
    );
}
