//! Zero-token, active-project-scoped `/mcp` board tool tests.

mod common;
use cboard_core::seams::Clock;
use cboard_storage::boards;
use common::{mcp::*, world::*, *};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

/// A person's element on a board, written the way a socket would.
fn put_human(app: &TestApp, board: &str, element: Value) {
    let wire = cboard_core::board::wire_element(&element).expect("a wire element");
    let now = app.clock.now();
    let user = app.user.clone();
    app.db
        .write(|c| boards::apply_ops(c, now, board, &user, "seed", &[wire]))
        .unwrap();
}

struct Scene {
    w: World,
    human: String,
}

async fn scene() -> Scene {
    let mut w = World::new().await;
    let p = w.p.clone();
    set_active(&mut w.app, Some(&p)).await;
    let (human, _ai) = w.app.boards_of(&p);
    Scene { w, human }
}

async fn new_board(w: &mut World) -> String {
    let r = rpc(
        &mut w.app,
        None,
        call("create_ai_board", json!({"name": "  Work  "})),
    )
    .await;
    let d = data(&r);
    assert_eq!(d["name"], "Work", "the name is trimmed");
    assert_eq!(d["source_board_ids"], json!([]));
    d["id"].as_str().unwrap().to_owned()
}

async fn ops(w: &mut World, board: &str, ops: Value) -> Resp {
    rpc(
        &mut w.app,
        None,
        call("apply_ai_board_ops", json!({"board_id": board, "ops": ops})),
    )
    .await
}

async fn read(w: &mut World, tool: &str, board: &str, extra: Value) -> Value {
    let mut args = json!({"board_id": board});
    for (k, v) in extra.as_object().unwrap() {
        args[k] = v.clone();
    }
    data(&rpc(&mut w.app, None, call(tool, args)).await)
}

fn create(x: i64) -> Value {
    json!({"op": "create", "base_version": 0, "element": {"type": "rectangle", "x": x, "y": 0, "width": 10, "height": 10}})
}

#[tokio::test]
async fn mcp_board_requires_active_project_and_switches() {
    let mut w = World::new().await;
    let p1 = w.p.clone();
    let p2 = common::world::create(&mut w.app, json!({"title": "Second board project"})).await;
    let (h1, _a1) = w.app.boards_of(&p1);
    let (h2, _a2) = w.app.boards_of(&p2);

    // No active project -> NO_ACTIVE_PROJECT on all board tools.
    for (tool, args) in [
        ("list_boards", json!({})),
        ("read_human_board", json!({"board_id": h1})),
        ("read_ai_board", json!({"board_id": h1})),
        ("render_board_snapshot", json!({"board_id": h1})),
        ("create_ai_board", json!({"name": "Board"})),
        (
            "apply_ai_board_ops",
            json!({"board_id": h1, "ops": [create(1)]}),
        ),
    ] {
        assert_eq!(
            code(&rpc(&mut w.app, None, call(tool, args)).await),
            "NO_ACTIVE_PROJECT",
            "{tool}"
        );
    }

    // Switching active project scopes boards to the active project.
    set_active(&mut w.app, Some(&p1)).await;
    let b1 = data(&rpc(&mut w.app, None, call("list_boards", json!({}))).await);
    assert!(b1["boards"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["id"] == h1));
    assert!(!b1["boards"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["id"] == h2));

    set_active(&mut w.app, Some(&p2)).await;
    let b2 = data(&rpc(&mut w.app, None, call("list_boards", json!({}))).await);
    assert!(b2["boards"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["id"] == h2));
    assert!(!b2["boards"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["id"] == h1));
}

#[tokio::test]
async fn mcp_board_ops_assign_ids_versions_and_bindings() {
    let Scene { mut w, .. } = scene().await;
    let board = new_board(&mut w).await;
    let r = ops(
        &mut w,
        &board,
        json!([
            {"op": "create", "base_version": 0, "client_id": "box",
             "element": {"type": "rectangle", "x": 0, "y": 0, "width": 50, "height": 50}},
            {"op": "create", "base_version": 0,
             "element": {"type": "text", "x": 5, "y": 5, "width": 40, "height": 20, "text": "hello", "containerId": "box"}},
            {"op": "create", "base_version": 0, "element": {"type": "arrow", "x": 0, "y": 0, "width": 30, "height": 40}}
        ]),
    )
    .await;
    let d = data(&r);
    assert_eq!(d["rejected"], json!([]));
    assert_eq!(d["seq"], 3);
    let box_id = d["accepted"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(d["accepted"][0]["client_id"], "box");
    assert!(d["accepted"][1].get("client_id").is_none());

    let scene = read(&mut w, "read_ai_board", &board, json!({})).await;
    let els = scene["elements"].as_array().unwrap();
    assert_eq!(els.len(), 3);
    let by = |id: &str| els.iter().find(|e| e["id"] == id).unwrap().clone();
    let text = by(d["accepted"][1]["id"].as_str().unwrap());
    assert_eq!(text["containerId"], box_id.as_str());
    assert_eq!(
        (text["fontSize"].clone(), text["originalText"].clone()),
        (json!(20), json!("hello"))
    );
    let arrow = by(d["accepted"][2]["id"].as_str().unwrap());
    assert_eq!(arrow["points"], json!([[0, 0], [30, 40]]));
    assert_eq!(arrow["endArrowhead"], "arrow");

    for e in els {
        assert_eq!(
            (
                e["version"].clone(),
                e["author_kind"].clone(),
                e["last_editor_kind"].clone()
            ),
            (json!(1), json!("agent"), json!("agent"))
        );
    }

    // Update, stale update, and twice-stale read_current hint (no project_id field).
    let upd = |v: i64, x: i64| json!([{"op": "update", "element_id": box_id, "base_version": v, "element": {"x": x}}]);
    let d2 = data(&ops(&mut w, &board, upd(1, 7)).await);
    assert_eq!(d2["accepted"][0]["version"], 2);
    let d3 = data(&ops(&mut w, &board, upd(1, 8)).await);
    assert_eq!(d3["rejected"][0]["reason"], "STALE_ELEMENT");
    assert_eq!(d3["rejected"][0]["current"]["x"], 7);
    assert_eq!(d3["rejected"][0]["op_index"], 0);

    let twice = json!([
        {"op": "update", "element_id": box_id, "base_version": 1, "element": {"x": 1}},
        {"op": "update", "element_id": box_id, "base_version": 1, "element": {"x": 2}}
    ]);
    let d4 = data(&ops(&mut w, &board, twice).await);
    assert!(d4["rejected"][0]["current"].is_object());
    assert_eq!(d4["rejected"][1]["current"], Value::Null);
    assert_eq!(d4["rejected"][1]["current_omitted"], true);
    assert_eq!(
        d4["rejected"][1]["read_current"]["element_id"],
        box_id.as_str()
    );
    assert!(
        d4["rejected"][1]["read_current"]
            .get("project_id")
            .is_none(),
        "read_current hint must omit project_id"
    );

    // Delete tombstone preserves fields and drops from live digest.
    let del = data(
        &ops(
            &mut w,
            &board,
            json!([{"op": "delete", "element_id": box_id, "base_version": 2}]),
        )
        .await,
    );
    assert_eq!(del["accepted"][0]["version"], 3);
    let one = read(
        &mut w,
        "read_ai_board",
        &board,
        json!({"element_id": box_id}),
    )
    .await;
    assert_eq!(one["elements"][0]["isDeleted"], true);
    assert_eq!(one["elements"][0]["x"], 7);
    assert_eq!(one["digest"]["elements"], json!([]));
}

#[tokio::test]
async fn mcp_board_ops_refuse_what_agents_may_not_send() {
    let Scene { mut w, human, .. } = scene().await;
    let board = new_board(&mut w).await;
    let rect = json!({"type": "rectangle", "x": 0, "y": 0, "width": 5, "height": 5});
    let with = |extra: Value| {
        let mut e = rect.clone();
        for (k, v) in extra.as_object().unwrap() {
            e[k] = v.clone();
        }
        json!([{"op": "create", "base_version": 0, "element": e}])
    };

    for (extra, want) in [
        (json!({"id": "mine"}), "SERVER_METADATA"),
        (json!({"version": 9}), "SERVER_METADATA"),
        (json!({"author_kind": "human"}), "SERVER_METADATA"),
        (json!({"font": "x"}), "INVALID_ELEMENT"),
        (json!({"opacity": 101}), "INVALID_ELEMENT"),
        (json!({"type": "image"}), "INVALID_ELEMENT"),
        (json!({"boundElements": [7]}), "INVALID_ELEMENT"),
    ] {
        let r = ops(&mut w, &board, with(extra)).await;
        assert_eq!(code(&r), want);
    }

    let dup = json!([
        {"op": "create", "base_version": 0, "client_id": "a", "element": rect},
        {"op": "create", "base_version": 0, "client_id": "a", "element": rect}
    ]);
    assert_eq!(code(&ops(&mut w, &board, dup).await), "DUPLICATE_CLIENT_ID");

    let big = json!([{"op": "create", "base_version": 0, "element": {"customData": {"k": "x".repeat(1_100_000)}}}]);
    assert_eq!(code(&ops(&mut w, &board, big).await), "SIZE_LIMIT");

    // Human-authored elements cannot be edited/deleted by an agent.
    put_human(
        &w.app,
        &board,
        json!({"id": "h1", "type": "rectangle", "version": 1, "versionNonce": 3, "index": "a9", "isDeleted": false, "x": 1, "y": 2}),
    );
    let r = ops(
        &mut w,
        &board,
        json!([
            {"op": "update", "element_id": "h1", "base_version": 1, "element": {"x": 50}},
            {"op": "delete", "element_id": "h1", "base_version": 1}
        ]),
    )
    .await;
    let d = data(&r);
    assert_eq!(d["accepted"], json!([]));
    assert_eq!(d["rejected"][0]["reason"], "HUMAN_AUTHORED_ELEMENT");

    // Human board stays read-only.
    assert_eq!(
        code(&ops(&mut w, &human, json!([create(1)])).await),
        "forbidden"
    );
    let r = rpc(
        &mut w.app,
        None,
        call("read_human_board", json!({"board_id": human})),
    )
    .await;
    assert_eq!(data(&r)["board"]["surface"], "human");

    // Snapshots return SNAPSHOT_UNAVAILABLE once authorized.
    let snap = rpc(
        &mut w.app,
        None,
        call("render_board_snapshot", json!({"board_id": board})),
    )
    .await;
    assert_eq!(code(&snap), "SNAPSHOT_UNAVAILABLE");

    // Archived project reads succeed and writes return PROJECT_ARCHIVED.
    let p = w.p.clone();
    let ar = w
        .app
        .post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    assert_eq!(ar.status, 200);
    assert_eq!(
        data(
            &rpc(
                &mut w.app,
                None,
                call("read_human_board", json!({"board_id": human})),
            )
            .await
        )["board"]["id"],
        human.as_str()
    );
    assert_eq!(
        code(
            &rpc(
                &mut w.app,
                None,
                call("create_ai_board", json!({"name": "late"})),
            )
            .await
        ),
        "PROJECT_ARCHIVED"
    );
    assert_eq!(
        code(&ops(&mut w, &board, json!([create(1)])).await),
        "PROJECT_ARCHIVED"
    );
}

#[tokio::test]
async fn mcp_board_ops_batch_of_200_and_listing_pagination() {
    let Scene { mut w, human, .. } = scene().await;
    let board = new_board(&mut w).await;
    let batch: Vec<Value> = (0..200).map(create).collect();
    let d = data(&ops(&mut w, &board, Value::Array(batch)).await);
    assert_eq!(d["accepted"].as_array().unwrap().len(), 200);
    assert_eq!(d["seq"], 200);

    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..10 {
        let extra = match &cursor {
            Some(c) => json!({"limit": 75, "cursor": c}),
            None => json!({"limit": 75}),
        };
        let page = read(&mut w, "read_ai_board", &board, extra).await;
        seen.extend(
            page["elements"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].as_str().unwrap().to_owned()),
        );
        match page["next_cursor"].as_str() {
            Some(c) => {
                assert_eq!(page["truncated"], true);
                cursor = Some(c.to_owned());
            }
            None => {
                assert_eq!(page["truncated"], false);
                break;
            }
        }
    }
    let mut sorted = seen.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!((seen.len(), seen), (200, sorted));

    // Seed 102 more AI boards (total 105: human + ai + new_board + 102) to test cursor pagination.
    let p = w.p.clone();
    let user = w.app.user.clone();
    w.app
        .db
        .write(|c| {
            for i in 0..102 {
                cboard_storage::agent_boards::create_ai_board(
                    c,
                    w.app.clock.now(),
                    &cboard_core::ids::Id::new_v7().to_string(),
                    &p,
                    &format!("b{i}"),
                    &[],
                    &user,
                )?;
            }
            Ok::<_, cboard_storage::access::AccessError>(())
        })
        .unwrap();

    let first = data(&rpc(&mut w.app, None, call("list_boards", json!({}))).await);
    assert_eq!(first["boards"].as_array().unwrap().len(), 100);
    assert_eq!(first["truncated"], true);
    let cursor = first["next_cursor"].as_str().unwrap();
    let rest = data(
        &rpc(
            &mut w.app,
            None,
            call("list_boards", json!({"cursor": cursor})),
        )
        .await,
    );
    assert_eq!(rest["boards"].as_array().unwrap().len(), 5);
    assert_eq!(
        (rest["truncated"].clone(), rest["next_cursor"].clone()),
        (json!(false), Value::Null)
    );
    let all: Vec<&str> = first["boards"]
        .as_array()
        .unwrap()
        .iter()
        .chain(rest["boards"].as_array().unwrap())
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert!(all.windows(2).all(|w| w[0] < w[1]));
    assert!(all.contains(&human.as_str()));
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn next_frame(ws: &mut Socket) -> Value {
    loop {
        let m = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
            .await
            .expect("a frame within 5 s")
            .unwrap()
            .unwrap();
        if let tokio_tungstenite::tungstenite::Message::Text(t) = m {
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if !(v["type"] == "presence" && v["peers"] == json!([])) {
                return v;
            }
        }
    }
}

#[tokio::test]
async fn mcp_board_agent_writes_reach_open_sockets() {
    let Scene { mut w, .. } = scene().await;
    let board = new_board(&mut w).await;
    let addr = w.app.serve().await;
    let mut req = format!("ws://{addr}/ws/boards/{board}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("origin", HeaderValue::from_str(ORIGIN).unwrap());
    req.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("cboard_session={}", w.app.cookie.clone().unwrap()))
            .unwrap(),
    );
    let (mut ws, _) = connect_async(req).await.unwrap();
    ws.send(Message::Text(
        json!({"type": "hello", "protocol": 1, "lastSeq": null})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    assert_eq!(next_frame(&mut ws).await["type"], "snapshot");
    let d = data(&ops(&mut w, &board, json!([create(3)])).await);
    let id = d["accepted"][0]["id"].as_str().unwrap().to_owned();
    let delta = next_frame(&mut ws).await;
    assert_eq!(delta["type"], "delta");
    assert_eq!(delta["elements"][0]["id"], id.as_str());
    assert_eq!(delta["meta"][&id]["authorKind"], "agent");
}
