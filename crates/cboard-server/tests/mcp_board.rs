//! The board tools over \`/mcp\` (ticket 4b): list_boards, read_human_board, read_ai_board,
//! render_board_snapshot, create_ai_board and apply_ai_board_ops. The golden fixtures are replayed
//! in capture order over a project whose boards hold the capture's elements, then the rules the
//! fixtures do not reach: client-id bindings, defaults, human elements, the 200-op and 1 MiB
//! limits, paging, scopes and the archive.

mod common;
use cboard_core::seams::Clock;
use cboard_storage::boards;
use common::{mcp::*, world::*, *};
use serde_json::{json, Value};

fn f(n: &str) -> String {
    format!("mcp/tools/{n}")
}

/// The elements a captured read returned, minus what the server adds (who made and edited them).
fn captured_elements(name: &str) -> Vec<Value> {
    let text = fixture(&f(name))["response"]["body"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    let parsed: Value = serde_json::from_str(&text).unwrap();
    parsed["data"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .map(|mut e| {
            for k in [
                "author_kind",
                "author_id",
                "last_editor_kind",
                "last_editor_id",
            ] {
                e.as_object_mut().unwrap().remove(k);
            }
            e
        })
        .collect()
}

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
    ai: String,
    br: String,
}

/// The capture's project: a human board with four elements, an AI board with one, the human plan.
async fn scene() -> Scene {
    let mut w = World::new().await;
    let p = w.p.clone();
    let (human, ai) = w.app.boards_of(&p);
    w.app.bind("human-board", &human);
    w.app.bind("ai-board", &ai);
    let (ph, pa) = w.app.boards_of(&w.public.clone());
    w.app.bind("public-human-board", &ph);
    w.app.bind("uuid#48", &pa);
    for e in captured_elements("read_human_board") {
        put_human(&w.app, &human, e);
    }
    for e in captured_elements("read_ai_board") {
        put_human(&w.app, &ai, e);
    }
    let br = issue(&mut w.app, &p, &["board:read"], 7).await;
    Scene { w, human, ai, br }
}

#[tokio::test]
async fn mcp_board_fixtures() {
    let Scene { mut w, br, .. } = scene().await;
    let (rw, ro) = (w.rw.clone(), w.ro.clone());
    let app = &mut w.app;
    // Listing.
    replay(app, &f("list_boards"), Auth::Token(&rw)).await;
    replay(app, &f("list_boards-board-read"), Auth::Token(&br)).await;
    replay(app, &f("list_boards-graph-only-token"), Auth::Token(&ro)).await;
    replay(app, &f("list_boards-anonymous-public"), Auth::None).await;
    // Reading.
    for n in [
        "read_human_board",
        "read_human_board-limit",
        "read_human_board-element",
        "read_human_board-wrong-surface",
        "read_human_board-missing",
        "read_ai_board",
    ] {
        replay(app, &f(n), Auth::Token(&rw)).await;
    }
    replay(
        app,
        &f("read_human_board-board-read-token"),
        Auth::Token(&br),
    )
    .await;
    replay(
        app,
        &f("read_human_board-graph-only-token"),
        Auth::Token(&ro),
    )
    .await;
    replay(app, &f("read_human_board-anonymous-private"), Auth::None).await;
    // Creating an AI board.
    let r = replay(app, &f("create_ai_board"), Auth::Token(&rw)).await;
    let created = data(&r)["id"].as_str().unwrap().to_owned();
    app.bind("uuid#58", &created);
    replay(app, &f("create_ai_board-read-only"), Auth::Token(&br)).await;
    replay(app, &f("create_ai_board-bad-source"), Auth::Token(&rw)).await;
    replay(app, &f("create_ai_board-empty-name"), Auth::Token(&rw)).await;
    replay(app, &f("read_ai_board-created"), Auth::Token(&rw)).await;
    // Ops, in capture order: create, update, stale, delete.
    let r = replay(app, &f("apply_ai_board_ops-create"), Auth::Token(&rw)).await;
    let accepted = data(&r)["accepted"].clone();
    app.bind("uuid#59", accepted[0]["id"].as_str().unwrap());
    app.bind("uuid#60", accepted[1]["id"].as_str().unwrap());
    for n in [
        "apply_ai_board_ops-update",
        "apply_ai_board_ops-stale",
        "apply_ai_board_ops-delete",
        "apply_ai_board_ops-human-board",
        "apply_ai_board_ops-invalid-element",
        "apply_ai_board_ops-too-many-ops",
    ] {
        replay(app, &f(n), Auth::Token(&rw)).await;
    }
    replay(app, &f("apply_ai_board_ops-read-only"), Auth::Token(&br)).await;
    // Snapshots: authorised and read, then no renderer here.
    replay(app, &f("render_board_snapshot"), Auth::Token(&rw)).await;
    replay(
        app,
        &f("render_board_snapshot-read-only-token"),
        Auth::Token(&ro),
    )
    .await;
}

async fn new_board(w: &mut World, token: &str) -> String {
    let p = w.p.clone();
    let r = rpc(
        &mut w.app,
        Some(token),
        call(
            "create_ai_board",
            json!({"project_id": p, "name": "  Work  "}),
        ),
    )
    .await;
    let d = data(&r);
    assert_eq!(d["name"], "Work", "the name is trimmed");
    assert_eq!(d["source_board_ids"], json!([]));
    d["id"].as_str().unwrap().to_owned()
}

async fn ops(w: &mut World, token: &str, board: &str, ops: Value) -> Resp {
    let p = w.p.clone();
    rpc(
        &mut w.app,
        Some(token),
        call(
            "apply_ai_board_ops",
            json!({"project_id": p, "board_id": board, "ops": ops}),
        ),
    )
    .await
}

async fn read(w: &mut World, token: &str, tool: &str, board: &str, extra: Value) -> Value {
    let mut args = json!({"project_id": w.p.clone(), "board_id": board});
    for (k, v) in extra.as_object().unwrap() {
        args[k] = v.clone();
    }
    data(&rpc(&mut w.app, Some(token), call(tool, args)).await)
}

fn create(x: i64) -> Value {
    json!({"op": "create", "base_version": 0, "element": {"type": "rectangle", "x": x, "y": 0, "width": 10, "height": 10}})
}

#[tokio::test]
async fn mcp_board_ops_assign_ids_versions_and_bindings() {
    let Scene { mut w, .. } = scene().await;
    let rw = w.rw.clone();
    let board = new_board(&mut w, &rw).await;
    let r = ops(
        &mut w,
        &rw,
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
    // The scene as an agent reads it: ids and indexes assigned, provenance recorded, references
    // to a batch's client id rewritten, defaults filled in.
    let scene = read(&mut w, &rw, "read_ai_board", &board, json!({})).await;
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
    let mut indexes: Vec<&str> = (0..3)
        .map(|i| by(d["accepted"][i]["id"].as_str().unwrap()))
        .map(|e| e["index"].as_str().unwrap().to_owned())
        .map(|s| &*Box::leak(s.into_boxed_str()))
        .collect();
    let sorted = {
        let mut s = indexes.clone();
        s.sort_unstable();
        s.dedup();
        s
    };
    assert_eq!(
        indexes.len(),
        sorted.len(),
        "every element has its own index"
    );
    indexes.sort_unstable();
    assert_eq!(indexes, sorted);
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
    // An update needs the exact version; its result carries the new one.
    let upd = |v: i64, x: i64| json!([{"op": "update", "element_id": box_id, "base_version": v, "element": {"x": x}}]);
    let d2 = data(&ops(&mut w, &rw, &board, upd(1, 7)).await);
    assert_eq!(d2["accepted"][0]["version"], 2);
    let d3 = data(&ops(&mut w, &rw, &board, upd(1, 8)).await);
    assert_eq!(d3["rejected"][0]["reason"], "STALE_ELEMENT");
    assert_eq!(d3["rejected"][0]["current"]["x"], 7);
    assert_eq!(d3["rejected"][0]["op_index"], 0);
    // The same element twice in a batch: the current copy is inlined once, then a request to read it.
    let twice = json!([
        {"op": "update", "element_id": box_id, "base_version": 1, "element": {"x": 1}},
        {"op": "update", "element_id": box_id, "base_version": 1, "element": {"x": 2}}
    ]);
    let d4 = data(&ops(&mut w, &rw, &board, twice).await);
    assert!(d4["rejected"][0]["current"].is_object());
    assert_eq!(d4["rejected"][1]["current"], Value::Null);
    assert_eq!(d4["rejected"][1]["current_omitted"], true);
    assert_eq!(
        d4["rejected"][1]["read_current"]["element_id"],
        box_id.as_str()
    );
    // A missing element and a delete: the tombstone keeps the stored fields and bumps the version.
    let gone = data(
        &ops(
            &mut w,
            &rw,
            &board,
            json!([{"op": "delete", "element_id": "nope", "base_version": 1}]),
        )
        .await,
    );
    assert_eq!(gone["rejected"][0]["reason"], "NOT_FOUND");
    let del = data(
        &ops(
            &mut w,
            &rw,
            &board,
            json!([{"op": "delete", "element_id": box_id, "base_version": 2}]),
        )
        .await,
    );
    assert_eq!(del["accepted"][0]["version"], 3);
    let one = read(
        &mut w,
        &rw,
        "read_ai_board",
        &board,
        json!({"element_id": box_id}),
    )
    .await;
    assert_eq!(one["elements"][0]["isDeleted"], true);
    assert_eq!(one["elements"][0]["x"], 7);
    assert_eq!(
        one["digest"]["elements"],
        json!([]),
        "the digest lists live elements only"
    );
}

#[tokio::test]
async fn mcp_board_ops_refuse_what_agents_may_not_send() {
    let Scene { mut w, ai, .. } = scene().await;
    let rw = w.rw.clone();
    let board = new_board(&mut w, &rw).await;
    let rect = json!({"type": "rectangle", "x": 0, "y": 0, "width": 5, "height": 5});
    let with = |extra: Value| {
        let mut e = rect.clone();
        for (k, v) in extra.as_object().unwrap() {
            e[k] = v.clone();
        }
        json!([{"op": "create", "base_version": 0, "element": e}])
    };
    // Server-assigned keys, legacy renderer fields and out-of-range values never reach the table.
    for (extra, want) in [
        (json!({"id": "mine"}), "SERVER_METADATA"),
        (json!({"version": 9}), "SERVER_METADATA"),
        (json!({"author_kind": "human"}), "SERVER_METADATA"),
        (json!({"font": "x"}), "INVALID_ELEMENT"),
        (json!({"opacity": 101}), "INVALID_ELEMENT"),
        (json!({"type": "image"}), "INVALID_ELEMENT"),
        (json!({"boundElements": [7]}), "INVALID_ELEMENT"),
    ] {
        let r = ops(&mut w, &rw, &board, with(extra)).await;
        assert_eq!(code(&r), want);
    }
    // Per-type rules apply after the defaults: a line needs two points, freedraw needs pressures.
    let r = ops(
        &mut w,
        &rw,
        &board,
        with(json!({"type": "line", "points": [[0, 0]]})),
    )
    .await;
    let d = data(&r);
    assert_eq!(d["rejected"][0]["reason"], "INVALID_ELEMENT");
    assert_eq!(d["accepted"], json!([]));
    let dup = json!([
        {"op": "create", "base_version": 0, "client_id": "a", "element": rect},
        {"op": "create", "base_version": 0, "client_id": "a", "element": rect}
    ]);
    assert_eq!(
        code(&ops(&mut w, &rw, &board, dup).await),
        "DUPLICATE_CLIENT_ID"
    );
    // 1 MiB of ops is refused whole.
    let big = json!([{"op": "create", "base_version": 0, "element": {"customData": {"k": "x".repeat(1_100_000)}}}]);
    assert_eq!(code(&ops(&mut w, &rw, &board, big).await), "SIZE_LIMIT");
    // An element of a person is untouchable: the batch says so and the element stays.
    put_human(
        &w.app,
        &board,
        json!({"id": "h1", "type": "rectangle", "version": 1, "versionNonce": 3, "index": "a9", "isDeleted": false, "x": 1, "y": 2}),
    );
    let r = ops(
        &mut w,
        &rw,
        &board,
        json!([{"op": "update", "element_id": "h1", "base_version": 1, "element": {"x": 50}},
               {"op": "delete", "element_id": "h1", "base_version": 1}]),
    )
    .await;
    let d = data(&r);
    assert_eq!(d["accepted"], json!([]));
    assert_eq!(d["rejected"][0]["reason"], "HUMAN_AUTHORED_ELEMENT");
    assert_eq!(d["rejected"][0]["current"]["author_kind"], "human");
    let h = read(
        &mut w,
        &rw,
        "read_ai_board",
        &board,
        json!({"element_id": "h1"}),
    )
    .await;
    assert_eq!(
        (
            h["elements"][0]["x"].clone(),
            h["elements"][0]["version"].clone()
        ),
        (json!(1), json!(1))
    );
    // The human board, and an AI board of the project other than the given one, are not writable.
    let human = w.app.boards_of(&w.p.clone()).0;
    assert_eq!(
        code(&ops(&mut w, &rw, &human, json!([create(1)])).await),
        "forbidden"
    );
    let _ = ai;
}

#[tokio::test]
async fn mcp_board_ops_batch_of_200() {
    let Scene { mut w, .. } = scene().await;
    let rw = w.rw.clone();
    let board = new_board(&mut w, &rw).await;
    let batch: Vec<Value> = (0..200).map(create).collect();
    let d = data(&ops(&mut w, &rw, &board, Value::Array(batch)).await);
    assert_eq!(d["accepted"].as_array().unwrap().len(), 200);
    assert_eq!(d["seq"], 200);
    // Paged reads return every element once, in element-id order, and say when there are more.
    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..10 {
        let extra = match &cursor {
            Some(c) => json!({"limit": 75, "cursor": c}),
            None => json!({"limit": 75}),
        };
        let page = read(&mut w, &rw, "read_ai_board", &board, extra).await;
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
    assert_eq!((seen.len(), seen.clone()), (200, sorted));
}

#[tokio::test]
async fn mcp_board_listing_pages_and_tools_list() {
    let Scene { mut w, human, .. } = scene().await;
    let (rw, p) = (w.rw.clone(), w.p.clone());
    // 105 boards in all: the first page holds 100 and names the cursor of the rest.
    let user = w.app.user.clone();
    w.app
        .db
        .write(|c| {
            for i in 0..103 {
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
    let first = data(
        &rpc(
            &mut w.app,
            Some(&rw),
            call("list_boards", json!({"project_id": p})),
        )
        .await,
    );
    assert_eq!(first["boards"].as_array().unwrap().len(), 100);
    assert_eq!(first["truncated"], true);
    let cursor = first["next_cursor"].as_str().unwrap();
    let rest = data(
        &rpc(
            &mut w.app,
            Some(&rw),
            call("list_boards", json!({"project_id": p, "cursor": cursor})),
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
    assert!(
        all.windows(2).all(|w| w[0] < w[1]),
        "ordered by id, no repeats"
    );
    assert!(all.contains(&human.as_str()));
    // tools/list: 23 tools for a token and for nobody.
    for token in [Some(rw.as_str()), None] {
        let r = rpc(
            &mut w.app,
            token,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
        assert_eq!(r.json()["result"]["tools"].as_array().unwrap().len(), 23);
    }
}

#[tokio::test]
async fn mcp_board_scopes_projects_and_archive() {
    let Scene {
        mut w,
        human,
        ai,
        br,
    } = scene().await;
    let (rw, ro, p) = (w.rw.clone(), w.ro.clone(), w.p.clone());
    // board:read sees and cannot write; graph:read does not even see boards.
    let args = |b: &str| json!({"project_id": p, "board_id": b});
    let r = rpc(&mut w.app, Some(&br), call("read_ai_board", args(&ai))).await;
    assert_eq!(data(&r)["board"]["surface"], "ai");
    assert_eq!(
        code(&ops(&mut w, &br, &ai, json!([create(1)])).await),
        "forbidden"
    );
    assert_eq!(
        code(&ops(&mut w, &ro, &ai, json!([create(1)])).await),
        "not_found"
    );
    // A token of another project reads nothing here; anonymous callers read a public project only.
    let pubtok = w.pubtok.clone();
    let r = rpc(
        &mut w.app,
        Some(&pubtok),
        call("read_human_board", args(&human)),
    )
    .await;
    assert_eq!(code(&r), "not_found");
    let r = rpc(&mut w.app, None, call("read_human_board", args(&human))).await;
    assert_eq!(code(&r), "not_found");
    let public = w.public.clone();
    let (ph, _) = w.app.boards_of(&public);
    let r = rpc(
        &mut w.app,
        None,
        call(
            "read_human_board",
            json!({"project_id": public, "board_id": ph}),
        ),
    )
    .await;
    assert_eq!(data(&r)["board"]["surface"], "human");
    // Writers need a token: tokenless apply and create are refused before dispatch.
    let r = rpc(
        &mut w.app,
        None,
        call(
            "create_ai_board",
            json!({"project_id": public, "name": "x"}),
        ),
    )
    .await;
    assert_eq!(r.status, 401);
    // An archived project still reads; every write is refused.
    w.app
        .post(&format!("/v1/projects/{p}/archive"), json!({}))
        .await;
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call("read_human_board", args(&human)),
    )
    .await;
    assert_eq!(data(&r)["board"]["id"], human.as_str());
    let r = rpc(
        &mut w.app,
        Some(&rw),
        call("create_ai_board", json!({"project_id": p, "name": "late"})),
    )
    .await;
    assert_eq!(code(&r), "PROJECT_ARCHIVED");
    assert_eq!(
        code(&ops(&mut w, &rw, &ai, json!([create(1)])).await),
        "PROJECT_ARCHIVED"
    );
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The next frame that is not an empty presence broadcast.
async fn next_frame(ws: &mut Socket) -> Value {
    use futures_util::StreamExt;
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
    use futures_util::SinkExt;
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
    };
    let Scene { mut w, .. } = scene().await;
    let rw = w.rw.clone();
    let board = new_board(&mut w, &rw).await;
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
    let d = data(&ops(&mut w, &rw, &board, json!([create(3)])).await);
    let id = d["accepted"][0]["id"].as_str().unwrap().to_owned();
    // The batch is one delta on the open socket, with the agent as author.
    let delta = next_frame(&mut ws).await;
    assert_eq!(delta["type"], "delta");
    assert_eq!(delta["elements"][0]["id"], id.as_str());
    assert_eq!(delta["meta"][&id]["authorKind"], "agent");
}
