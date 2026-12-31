//! One project as a `.cboard` file: the round trip, what stays out of the file, files made to do
//! harm, who may do it, and the version 1 fixture that later versions must keep importing.

mod common;

use axum::{body::Body, http::header};
use common::{mcp::*, world::issue, *};
use loro::{ExportMode, LoroDoc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

type Entries = BTreeMap<String, Vec<u8>>;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/project-v1.cboard"
);

/// Text that must never be in an exported file.
const PRIVATE: [&str; 13] = [
    "Deleted-sentence",
    "Deleted-node-title",
    "Deleted-node-text",
    "Deleted-element-text",
    "Logged-old-element-text",
    "Deleted-journal-node",
    "someone@private.example",
    "Private Person",
    "C:/private/folder",
    "Private-share-token",
    "private-relay.example",
    "Private-client-label",
    "golden",
];

fn png() -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::RgbImage::from_fn(6, 3, |x, y| image::Rgb([x as u8, y as u8, 7]))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

async fn ok(app: &mut TestApp, path: &str, body: Value) -> Value {
    let r = app.post(path, body).await;
    assert!(
        r.status < 300,
        "{path}: {}",
        String::from_utf8_lossy(&r.body)
    );
    r.json()
}

async fn ops(app: &mut TestApp, p: &str, ops: Value) -> Vec<String> {
    let out = ok(app, &format!("/v1/projects/{p}/scene/ops"), ops).await;
    out["created"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["node_id"].as_str().unwrap().to_owned())
        .collect()
}

async fn contribute(app: &mut TestApp, contribution: Value) -> Value {
    let r = rpc(
        app,
        None,
        call(
            "submit_contribution",
            json!({ "contribution": contribution }),
        ),
    )
    .await;
    let out = data(&r);
    assert_eq!(out["status"], "applied", "{out}");
    out
}

fn exec(app: &TestApp, sql: &str, params: impl rusqlite::Params) {
    app.db
        .write(|c| c.execute(sql, params).map(|_| ()))
        .unwrap();
}

/// A project with something of every kind, and everything private around it.
async fn seed(app: &mut TestApp) -> String {
    app.login().await;
    let p = app.project("Alpha").await;
    set_active(app, Some(&p)).await;

    exec(
        app,
        "INSERT INTO project_lifecycle_events(id, project_id, project_name, action, actor_id, at, old_value, new_value)
         VALUES ('01900000-0000-7000-8000-0000000000e1', ?1, 'Alpha', 'rename', ?2, '2027-01-01T00:00:00.000Z', 'First', 'Alpha')",
        [&p, &app.user],
    );

    // Graph: two nodes, an edge, a revision and a public mark.
    let source = json!([{"kind": "url", "ref": "https://example.org/a"}]);
    let first = contribute(
        app,
        json!({"contributionId": "c1", "nodes": [
            {"ref": "q", "type": "question", "title": "Which format?", "body": "Question body",
             "provenance": source, "clientKey": "q-format", "namespace": "seed"},
            {"ref": "c", "type": "claim", "title": "A zip with JSON lines", "body": "Claim body",
             "provenance": source}],
          "edges": [{"type": "answers", "from": "c", "to": "q", "provenance": source}]}),
    )
    .await;
    let q = first["nodeIds"][0].as_str().unwrap().to_owned();
    contribute(
        app,
        json!({"contributionId": "c2", "revisions": [
            {"nodeId": q, "expectedRevision": 1, "title": "Which file format?",
             "body": "Question body, revised", "provenance": source}]}),
    )
    .await;
    let r = app
        .call(
            "PUT",
            &format!("/v1/projects/{p}/nodes/{q}/visibility"),
            Some(json!({"public": true})),
        )
        .await;
    assert_eq!(r.status, 200);

    // Files.
    let mut upload = app.request("POST", &format!("/v1/projects/{p}/images"), None);
    *upload.body_mut() = Body::from(png());
    assert_eq!(app.send(upload).await.status, 201);
    let pdf = b"%PDF-1.7 seed".to_vec();
    exec(
        app,
        "INSERT INTO project_assets(project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind)
         VALUES (?1, ?2, 'application/pdf', 'pdf', ?3, ?4, ?5, 'human')",
        rusqlite::params![p, sha(&pdf), pdf.len() as i64, pdf, app.user],
    );

    // Scene: kept text with a link, a deleted sentence and a deleted node.
    let made = ops(
        app,
        &p,
        json!([
            {"op": "create", "kind": "NotebookDoc", "client_id": "n", "meta": {"title": "Notes"}},
            {"op": "create", "kind": "RichBlock", "parent": "$n", "meta": {"block": "paragraph"},
             "text": format!("Deleted-sentence. Kept sentence about [[cite:{q}]].")},
            {"op": "create", "kind": "NotebookDoc", "meta": {"title": "Deleted-node-title"}},
        ]),
    )
    .await;
    ops(
        app,
        &p,
        json!([
            {"op": "edit_text", "node": made[1], "pos": 0, "delete": 18},
            {"op": "mark", "node": made[1], "start": 0, "end": 4, "key": "bold", "value": true},
            {"op": "create", "kind": "RichBlock", "parent": made[2], "meta": {"block": "paragraph"},
             "text": "Deleted-node-text"},
        ]),
    )
    .await;
    ops(app, &p, json!([{"op": "delete", "node": made[2]}])).await;

    // Older whiteboards and journal, then carried into the scene.
    let (human, ai) = app.boards_of(&p);
    let element = |id: &str, text: &str, deleted: i64| {
        let data =
            json!({"type": "text", "text": text, "x": 1, "y": 2, "by": app.user}).to_string();
        app.db
            .write(|c| {
                c.execute("UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1", [&human])?;
                c.execute(
                    "INSERT INTO whiteboard_elements(board_id, element_id, version, version_nonce, is_deleted, data,
                       author_kind, author_id, last_editor_kind, last_editor_id, seq)
                     SELECT ?1, ?2, 1, 7, ?3, ?4, 'human', ?5, 'human', ?5, seq FROM whiteboard_seq WHERE board_id = ?1",
                    rusqlite::params![human, id, deleted, data, app.user],
                )
                .map(|_| ())
            })
            .unwrap();
    };
    element("live", "Logged-old-element-text", 0);
    element("gone", "Deleted-element-text", 1);
    app.db
        .write(|c| {
            c.execute(
                "UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1",
                [&human],
            )?;
            c.execute(
                "UPDATE whiteboard_elements SET version = 2, data = ?2,
                   seq = (SELECT seq FROM whiteboard_seq WHERE board_id = ?1)
                 WHERE board_id = ?1 AND element_id = 'live'",
                rusqlite::params![
                    human,
                    json!({"type": "text", "text": "Kept element"}).to_string()
                ],
            )
            .map(|_| ())
        })
        .unwrap();
    exec(
        app,
        "UPDATE whiteboards SET source_board_ids = json_array(?2) WHERE id = ?1",
        [&ai, &human],
    );
    let gif = b"GIF89a-seed".to_vec();
    exec(
        app,
        "INSERT INTO whiteboard_files(board_id, sha256, mime, byte_size, data, created_by, author_kind)
         VALUES (?1, ?2, 'image/gif', ?3, ?4, ?5, 'human')",
        rusqlite::params![human, sha(&gif), gif.len() as i64, gif, app.user],
    );
    for (id, title) in [
        ("01900000-0000-7000-8000-0000000000a1", "Kept journal entry"),
        (
            "01900000-0000-7000-8000-0000000000a2",
            "Deleted-journal-node",
        ),
    ] {
        exec(
            app,
            "INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title, body_md, tags)
             VALUES (?1, ?2, 'human', 'human', ?3, 'note', ?4, 'Body', '[\"tag\"]')",
            [id, &p, &app.user, title],
        );
    }
    let state = app.state.clone().unwrap();
    assert!(state.scene.catch_up_legacy(&p).await.unwrap() > 0);
    // The user deletes one of them in the scene and the row of the older journal goes too.
    let deleted: String = app
        .db
        .reader()
        .unwrap()
        .query_row(
            "SELECT node_id FROM scene_nodes WHERE project_id = ?1 AND title = 'Deleted-journal-node'",
            [&p],
            |r| r.get(0),
        )
        .unwrap();
    ops(app, &p, json!([{"op": "delete", "node": deleted}])).await;
    exec(
        app,
        "UPDATE journal_entries SET title = 'Renamed older entry' WHERE id = ?1",
        ["01900000-0000-7000-8000-0000000000a2"],
    );

    // Everything that must stay behind.
    let friend = app.other_user("Private Person");
    exec(
        app,
        "UPDATE users SET email = 'someone@private.example' WHERE id = ?1",
        [&friend],
    );
    app.set_role(&p, &friend, Some("editor"));
    issue(app, &p, &["graph:read"], 1).await;
    exec(
        app,
        "INSERT INTO agent_clients(id, user_id, label) VALUES ('private-client', ?1, 'Private-client-label')",
        [&app.user],
    );
    exec(
        app,
        "INSERT INTO project_workspaces(project_id, root, bound_at) VALUES (?1, 'C:/private/folder', '2027-01-01T00:00:00Z')",
        [&p],
    );
    exec(
        app,
        "INSERT INTO project_sync_rooms(project_id, room_id, relay_url, share_token, peer_id, loro_snapshot, last_synced_vv)
         VALUES (?1, 'private-room', 'http://private-relay.example', 'Private-share-token', 1, x'00', x'00')",
        [&p],
    );
    p
}

async fn export(app: &mut TestApp, p: &str) -> Vec<u8> {
    let r = app.get(&format!("/v1/projects/{p}/export")).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.header("content-type"), Some("application/zip"));
    r.body
}

async fn import(app: &mut TestApp, file: Vec<u8>) -> Resp {
    let mut req = app.request("POST", "/v1/projects/import", None);
    *req.body_mut() = Body::from(file);
    req.headers_mut()
        .insert(header::CONTENT_TYPE, "application/zip".parse().unwrap());
    app.send(req).await
}

async fn imported(app: &mut TestApp, file: Vec<u8>) -> String {
    let r = import(app, file).await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    r.json()["id"].as_str().unwrap().to_owned()
}

fn unzip(file: &[u8]) -> Entries {
    let mut zip = ZipArchive::new(Cursor::new(file)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index(i).unwrap();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            (entry.name().unwrap().into_owned(), data)
        })
        .collect()
}

fn zipped(entries: &Entries) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in entries {
        zip.start_file(name.as_str(), options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// The scene file with its whole history, readable.
fn scene_dump(bytes: &[u8]) -> (String, String) {
    let doc = LoroDoc::new();
    cboard_sync::scene::prepare_doc(&doc);
    doc.import(bytes).unwrap();
    assert!(!doc.is_shallow());
    let history = doc
        .export_json_updates(&Default::default(), &doc.oplog_vv())
        .unwrap();
    // The ids of the containers of a text depend on nothing that was written.
    let tree = doc.get_tree("scene");
    let mut now = Vec::new();
    for id in tree.nodes() {
        if tree.is_node_deleted(&id).unwrap() {
            continue;
        }
        let meta = tree.get_meta(id).unwrap();
        let text = match meta.get("text") {
            Some(loro::ValueOrContainer::Container(loro::Container::Text(t))) => {
                format!("{:?}", t.to_delta())
            }
            _ => String::new(),
        };
        let values = cboard_sync::scene::loro_to_json(&meta.get_deep_value());
        now.push(format!("{id} {:?} {values} {text}", tree.parent(id)));
    }
    now.sort();
    (now.join("\n"), serde_json::to_string(&history).unwrap())
}

/// What two exports of the same content have in common.
fn comparable(mut entries: Entries, rename: &[(&str, &str)]) -> BTreeMap<String, String> {
    let scene = entries.remove("scene/scene.loro").map(|b| scene_dump(&b).0);
    let mut out: BTreeMap<String, String> = entries
        .into_iter()
        .map(|(name, data)| {
            let mut text = String::from_utf8_lossy(&data).into_owned();
            if name == "manifest.json" {
                let mut manifest: Value = serde_json::from_str(&text).unwrap();
                manifest["exported_at"] = Value::Null;
                text = manifest.to_string();
            }
            (name, text)
        })
        .collect();
    out.extend(scene.map(|s| ("scene/scene.loro".to_owned(), s)));
    for (name, text) in &mut out {
        for (new, old) in rename {
            *text = text.replace(new, old);
        }
        // Rows ordered by an id change their order when the id is new.
        if name.ends_with(".jsonl") {
            let mut lines: Vec<&str> = text.lines().collect();
            lines.sort_unstable();
            *text = lines.join("\n");
        }
    }
    out
}

fn counts(app: &TestApp) -> BTreeMap<String, i64> {
    let conn = app.db.reader().unwrap();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '%_fts%' AND name NOT LIKE '%_tri%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    tables
        .into_iter()
        .map(|t| {
            let n = conn
                .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
                .unwrap();
            (t, n)
        })
        .collect()
}

fn lines(entries: &Entries, name: &str) -> Vec<Value> {
    std::str::from_utf8(&entries[name])
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn a_project_comes_back_whole_in_an_empty_database() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let file = export(&mut a, &p).await;
    let first = unzip(&file);

    let mut b = TestApp::new();
    b.login().await;
    let id = imported(&mut b, file).await;
    assert_eq!(id, p, "a free id is kept");
    let second = unzip(&export(&mut b, &id).await);
    assert_eq!(comparable(second, &[]), comparable(first.clone(), &[]));

    for (name, rows) in [
        ("graph/nodes.jsonl", 3),
        ("graph/edges.jsonl", 1),
        ("graph/contributions.jsonl", 2),
        ("graph/public.jsonl", 1),
        ("graph/identities.jsonl", 1),
        ("boards/boards.jsonl", 2),
        ("boards/elements.jsonl", 1),
        ("boards/files.jsonl", 1),
        ("journal/entries.jsonl", 2),
        ("assets/index.jsonl", 3),
    ] {
        assert_eq!(lines(&first, name).len(), rows, "{name}");
    }
    assert_eq!(first[&format!("assets/{}.png", sha(&png()))], png());
    // Private, the importer's, and usable.
    let (visibility, owner): (String, String) =
        b.db.reader()
            .unwrap()
            .query_row(
                "SELECT visibility, owner_id FROM projects WHERE id = ?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
    assert_eq!((visibility.as_str(), owner), ("private", b.user.clone()));
    let image = b
        .get(&format!("/v1/projects/{id}/images/{}", sha(&png())))
        .await;
    assert_eq!((image.status, image.body), (200, png()));
    set_active(&mut b, Some(&id)).await;
    let found = data(
        &rpc(
            &mut b,
            None,
            call("query_graph", json!({"text": "revised"})),
        )
        .await,
    );
    assert_eq!(found["nodes"].as_array().unwrap().len(), 1, "{found}");
    let status = data(
        &rpc(
            &mut b,
            None,
            call("get_contribution_status", json!({"contribution_id": "c1"})),
        )
        .await,
    );
    assert_eq!(status["status"], "applied");
    // The older journal entry that was deleted in the scene stays deleted.
    let state = b.state.clone().unwrap();
    assert_eq!(state.scene.catch_up_legacy(&id).await.unwrap(), 0);
    // And the scene can be written to.
    ops(
        &mut b,
        &id,
        json!([{"op": "create", "kind": "NotebookDoc", "meta": {"title": "After"}}]),
    )
    .await;
}

#[tokio::test]
async fn the_same_database_gets_a_separate_project_and_the_first_one_is_untouched() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let file = export(&mut a, &p).await;
    let new = imported(&mut a, file.clone()).await;
    assert_ne!(new, p);
    let original = unzip(&file);
    assert_eq!(
        comparable(unzip(&export(&mut a, &p).await), &[]),
        comparable(original.clone(), &[])
    );

    let copy = unzip(&export(&mut a, &new).await);
    let mut rename = vec![(new.clone(), p.clone())];
    for name in [
        "boards/boards.jsonl",
        "journal/entries.jsonl",
        "history/events.jsonl",
    ] {
        let key = |row: &Value| format!("{}{}{}", row["name"], row["title"], row["action"]);
        let old: BTreeMap<String, String> = lines(&original, name)
            .iter()
            .map(|r| (key(r), r["id"].as_str().unwrap().to_owned()))
            .collect();
        for row in lines(&copy, name) {
            let id = row["id"].as_str().unwrap().to_owned();
            let before = old[&key(&row)].clone();
            assert_ne!(id, before, "{name}: a taken id gets a new one");
            rename.push((id, before));
        }
    }
    let rename: Vec<(&str, &str)> = rename
        .iter()
        .map(|(n, o)| (n.as_str(), o.as_str()))
        .collect();
    assert_eq!(comparable(copy, &rename), comparable(original, &[]));
    let state = a.state.clone().unwrap();
    assert_eq!(state.scene.catch_up_legacy(&new).await.unwrap(), 0);
}

#[tokio::test]
async fn a_deleted_project_comes_back_with_its_id() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let file = export(&mut a, &p).await;
    ok(&mut a, &format!("/v1/projects/{p}/archive"), json!({})).await;
    let r = a
        .call(
            "DELETE",
            &format!("/v1/projects/{p}"),
            Some(json!({"confirmName": "Alpha"})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(imported(&mut a, file.clone()).await, p);
    // Its events outlived it and are not there twice.
    let before = lines(&unzip(&file), "history/events.jsonl");
    let after = lines(&unzip(&export(&mut a, &p).await), "history/events.jsonl");
    assert!(!before.is_empty());
    for event in &before {
        let same = |e: &&Value| (&e["action"], &e["at"]) == (&event["action"], &event["at"]);
        assert_eq!(after.iter().filter(same).count(), 1, "{event}");
    }
    // Nothing of the deleted document is left in memory to be written over the new one.
    ops(
        &mut a,
        &p,
        json!([{"op": "create", "kind": "NotebookDoc", "meta": {"title": "After"}}]),
    )
    .await;
    let again = unzip(&export(&mut a, &p).await);
    let titles = |e: &Entries| {
        let mut t: Vec<String> = lines(e, "scene/nodes.jsonl")
            .iter()
            .map(|r| r["title"].to_string())
            .collect();
        t.sort();
        t
    };
    let mut expected = titles(&unzip(&file));
    expected.push("\"After\"".to_owned());
    expected.sort();
    assert_eq!(titles(&again), expected);
}

#[tokio::test]
async fn nothing_private_or_deleted_is_in_the_file() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let friend: String =
        a.db.reader()
            .unwrap()
            .query_row(
                "SELECT id FROM users WHERE display_name = 'Private Person'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    let token_hash: String =
        a.db.reader()
            .unwrap()
            .query_row("SELECT token_hash FROM access_tokens", [], |r| r.get(0))
            .unwrap();
    let mut entries = unzip(&export(&mut a, &p).await);
    let scene = scene_dump(&entries.remove("scene/scene.loro").unwrap());
    let mut all = format!("{}{}", scene.0, scene.1);
    for (name, data) in &entries {
        all.push_str(name);
        all.push_str(&String::from_utf8_lossy(data));
    }
    let mut private: Vec<&str> = PRIVATE.to_vec();
    private.extend([
        friend.as_str(),
        a.user.as_str(),
        token_hash.as_str(),
        "private-room",
    ]);
    // "Logged-old-element-text" was replaced, so only the log still has it.
    for secret in private {
        assert!(!all.contains(secret), "{secret} is in the file");
    }
    for kept in [
        "Kept sentence",
        "Kept element",
        "Kept journal entry",
        "Renamed older entry",
    ] {
        assert!(all.contains(kept), "{kept} is missing");
    }
}

/// Shared projects and older databases hold files that an upload would refuse today.
#[tokio::test]
async fn a_picture_that_is_too_large_to_show_does_not_stop_the_import() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let mut wide = Vec::new();
    image::DynamicImage::new_luma8(9000, 2)
        .write_to(&mut Cursor::new(&mut wide), image::ImageFormat::Png)
        .unwrap();
    exec(
        &a,
        "INSERT INTO project_assets(project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind)
         VALUES (?1, ?2, 'image/png', 'image', ?3, ?4, 'relay', 'human')",
        rusqlite::params![p, sha(&wide), wide.len() as i64, wide],
    );
    let file = export(&mut a, &p).await;
    let mut b = TestApp::new();
    b.login().await;
    let new = imported(&mut b, file).await;
    let again = unzip(&export(&mut b, &new).await);
    assert_eq!(again[&format!("assets/{}.png", sha(&wide))], wide);
}

/// Who wrote an element and who changed it last may be two agents, or an agent and a person.
#[tokio::test]
async fn an_element_that_someone_else_changed_keeps_both() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let (_, ai) = a.boards_of(&p);
    const OTHER: &str = "00000000-0000-7000-8000-0000000000aa";
    let local = cboard_server::mcp::transport::LOCAL_MCP_AGENT_ID;
    let user = a.user.clone();
    let cases = [
        ("local-then-person", "agent", local, "human", user.as_str()),
        ("local-then-other", "agent", local, "agent", OTHER),
        ("other-then-local", "agent", OTHER, "agent", local),
    ];
    for (id, author_kind, author, editor_kind, editor) in cases {
        a.db.write(|c| {
            let next = "UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = ?1";
            c.execute(next, [&ai])?;
            c.execute(
                "INSERT INTO whiteboard_elements(board_id, element_id, version, version_nonce, data,
                   author_kind, author_id, last_editor_kind, last_editor_id, seq)
                 SELECT ?1, ?2, 1, 7, '{}', ?3, ?4, ?3, ?4, seq FROM whiteboard_seq WHERE board_id = ?1",
                rusqlite::params![ai, id, author_kind, author],
            )?;
            c.execute(next, [&ai])?;
            c.execute(
                "UPDATE whiteboard_elements SET version = 2, last_editor_kind = ?3, last_editor_id = ?4,
                   seq = (SELECT seq FROM whiteboard_seq WHERE board_id = ?1)
                 WHERE board_id = ?1 AND element_id = ?2",
                rusqlite::params![ai, id, editor_kind, editor],
            )
        })
        .unwrap();
    }
    let file = export(&mut a, &p).await;
    let mut b = TestApp::new();
    b.login().await;
    imported(&mut b, file).await;
    let conn = b.db.reader().unwrap();
    let mine = b.user.as_str();
    for (id, author, editor) in [
        ("local-then-person", local, mine),
        ("local-then-other", local, mine),
        ("other-then-local", mine, local),
    ] {
        let got: (String, String, i64) = conn
            .query_row(
                "SELECT author_id, last_editor_id, version FROM whiteboard_elements WHERE element_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(got, (author.into(), editor.into(), 2), "{id}");
    }
}

/// Agents choose the ids of contributions, so one can look like the id of the project.
#[tokio::test]
async fn a_contribution_named_like_the_project_keeps_its_id() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let source = json!([{"kind": "url", "ref": "https://example.org/a"}]);
    contribute(
        &mut a,
        json!({"contributionId": p, "nodes": [
            {"ref": "x", "type": "claim", "title": "Odd id", "body": "Body", "provenance": source}],
          "edges": []}),
    )
    .await;
    let file = export(&mut a, &p).await;
    let new = imported(&mut a, file).await;
    assert_ne!(new, p);
    let kept: bool = a
        .db
        .reader()
        .unwrap()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM graph_contributions WHERE project_id = ?1 AND id = ?2)",
            [&new, &p],
            |r| r.get(0),
        )
        .unwrap();
    assert!(kept);
}

/// A new source may not name a commit of only zeros, but graphs from before that rule hold some.
#[tokio::test]
async fn a_source_with_a_zero_commit_comes_back_unchanged() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let source = |commit: &str| {
        json!({"kind": "repo", "repo": "acme/app", "path": "src/heron.rs", "commit": commit,
               "startLine": 1, "endLine": 2})
    };
    contribute(
        &mut a,
        json!({"contributionId": "zero", "nodes": [
            {"ref": "x", "type": "claim", "title": "Herons nest early", "body": "Body",
             "provenance": [source(&"a".repeat(40))]}],
          "edges": []}),
    )
    .await;
    let old = source(&"0".repeat(40));
    exec(
        &a,
        "INSERT INTO graph_node_provenance(project_id, id, revision, ordinal, locator)
         SELECT project_id, id, revision, 1, ?2 FROM graph_node_provenance
         WHERE project_id = ?1 AND ordinal = 0 AND json_extract(locator, '$.path') = 'src/heron.rs'",
        [&p, &old.to_string()],
    );
    let sources = |app: &TestApp, p: &str| -> Vec<Value> {
        let db = app.db.reader().unwrap();
        let mut stmt = db
            .prepare(
                "SELECT locator FROM graph_node_provenance WHERE project_id = ?1
                 AND json_extract(locator, '$.path') = 'src/heron.rs' ORDER BY ordinal",
            )
            .unwrap();
        let rows = stmt.query_map([p], |r| r.get::<_, String>(0)).unwrap();
        rows.map(|r| serde_json::from_str(&r.unwrap()).unwrap())
            .collect()
    };
    let before = sources(&a, &p);
    assert_eq!(before.len(), 2);
    assert_eq!(before[1], old);

    let file = export(&mut a, &p).await;
    let mut b = TestApp::new();
    b.login().await;
    let new = imported(&mut b, file).await;
    assert_eq!(sources(&b, &new), before);
}

/// What cannot be imported again is no backup.
#[tokio::test]
async fn a_project_that_could_not_be_imported_is_not_exported() {
    let mut a = TestApp::new();
    a.login().await;
    let p = a.project("Deep").await;
    exec(
        &a,
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10001)
         INSERT INTO project_lifecycle_events(id, project_id, project_name, action, actor_id, at)
         SELECT printf('01900000-0000-7000-8000-%012x', i), ?1, 'Deep', 'rename', ?2, '2027-01-01T00:00:00Z' FROM n",
        [&p, &a.user],
    );
    let r = a.get(&format!("/v1/projects/{p}/export")).await;
    let (code, said) = r.error();
    assert_eq!((r.status, code.as_str()), (422, "EXPORT_REFUSED"), "{said}");
    assert!(said.contains("cannot be exported"), "{said}");

    let q = a.project("Deep scene").await;
    let mut parent = ops(
        &mut a,
        &q,
        json!([
            {"op": "create", "kind": "SpatialCanvas", "client_id": "p", "meta": {}},
            {"op": "create", "kind": "Frame", "parent": "$p", "meta": {}},
        ]),
    )
    .await
    .remove(1);
    for _ in 0..6 {
        let made: Vec<Value> = (0..50)
            .map(|i| {
                let above = if i == 0 {
                    parent.clone()
                } else {
                    format!("$g{}", i - 1)
                };
                json!({"op": "create", "kind": "Group", "client_id": format!("g{i}"),
                       "parent": above, "meta": {}})
            })
            .collect();
        parent = ops(&mut a, &q, made.into()).await.pop().unwrap();
    }
    let r = a.get(&format!("/v1/projects/{q}/export")).await;
    let (code, said) = r.error();
    assert_eq!((r.status, code.as_str()), (422, "EXPORT_REFUSED"), "{said}");
    assert!(said.contains("nested too deeply"), "{said}");
}

/// A valid file, changed, is refused with `code`, and leaves nothing behind.
async fn refused(file: Vec<u8>, status: u16, code: &str, message: &str) {
    let mut b = TestApp::new();
    b.login().await;
    let before = counts(&b);
    let r = import(&mut b, file).await;
    let (got, said) = r.error();
    assert_eq!((r.status, got.as_str()), (status, code), "{said}");
    assert!(said.contains(message), "{said:?} does not say {message:?}");
    assert_eq!(counts(&b), before, "{message}: something was stored");
}

fn changed(file: &[u8], f: impl FnOnce(&mut Entries)) -> Vec<u8> {
    let mut entries = unzip(file);
    f(&mut entries);
    zipped(&entries)
}

fn edit_line(entries: &mut Entries, name: &str, f: impl Fn(&mut Value)) {
    let mut rows = lines(entries, name);
    f(&mut rows[0]);
    let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
    entries.insert(name.to_owned(), text.into_bytes());
}

fn manifest(entries: &mut Entries, f: impl Fn(&mut Value)) {
    let mut value: Value = serde_json::from_slice(&entries["manifest.json"]).unwrap();
    f(&mut value);
    entries.insert("manifest.json".into(), value.to_string().into_bytes());
}

fn snapshot(f: impl FnOnce(&LoroDoc)) -> Vec<u8> {
    let doc = LoroDoc::new();
    cboard_sync::scene::prepare_doc(&doc);
    f(&doc);
    doc.commit();
    doc.export(ExportMode::Snapshot).unwrap()
}

#[tokio::test]
async fn files_made_to_do_harm_are_refused_and_store_nothing() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let file = export(&mut a, &p).await;
    let png_name = format!("assets/{}.png", sha(&png()));
    const BAD: (u16, &str) = (422, "IMPORT_REFUSED");
    let bad = |f: Box<dyn FnOnce(&mut Entries)>| changed(&file, f);

    refused(
        b"not a zip at all".to_vec(),
        BAD.0,
        BAD.1,
        "not a cboard project file",
    )
    .await;
    refused(
        zipped(&Entries::from([("a.txt".into(), b"x".to_vec())])),
        BAD.0,
        BAD.1,
        "not a cboard project file",
    )
    .await;
    refused(
        bad(Box::new(|e| manifest(e, |m| m["version"] = 2.into()))),
        422,
        "IMPORT_NEWER",
        "newer cboard",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            manifest(e, |m| m["project"]["id"] = "../../x".into())
        })),
        BAD.0,
        BAD.1,
        "valid id",
    )
    .await;
    // Unpacked sizes are counted, whatever the zip claims.
    refused(
        bad(Box::new(|e| {
            e.insert("manifest.json".into(), vec![b' '; 100_000]);
        })),
        BAD.0,
        BAD.1,
        "manifest.json is too large",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            e.insert("graph/nodes.jsonl".into(), vec![b'x'; 9 << 20]);
        })),
        BAD.0,
        BAD.1,
        "line in the file is too long",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            let deep = format!("{{\"a\":{}{}}}\n", "[".repeat(5000), "]".repeat(5000));
            e.insert("graph/nodes.jsonl".into(), deep.into_bytes());
        })),
        BAD.0,
        BAD.1,
        "damaged",
    )
    .await;
    let other = png_name.clone();
    refused(
        bad(Box::new(move |e| {
            e.insert(other, b"other bytes".to_vec());
        })),
        BAD.0,
        BAD.1,
        "does not match its hash",
    )
    .await;
    let gone = png_name.clone();
    refused(
        bad(Box::new(move |e| {
            e.remove(&gone);
        })),
        BAD.0,
        BAD.1,
        "is missing",
    )
    .await;
    // A page that says it is a picture: hash and size right, content not.
    let index = |data: &'static [u8], mime: &'static str, ext: &'static str| {
        changed(&file, |e| {
            let row = json!({"sha256": sha(data), "mime": mime, "asset_kind": "image",
                "byte_size": data.len(), "author_kind": "human"});
            e.insert("assets/index.jsonl".into(), format!("{row}\n").into_bytes());
            e.insert(format!("assets/{}.{ext}", sha(data)), data.to_vec());
            e.remove("boards/files.jsonl");
        })
    };
    refused(
        index(b"<script>1</script>", "image/png", "png"),
        BAD.0,
        BAD.1,
        "not a valid image/png",
    )
    .await;
    refused(
        index(b"<script>1</script>", "text/html", "html"),
        BAD.0,
        BAD.1,
        "not allowed",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            edit_line(e, "assets/index.jsonl", |r| {
                r["sha256"] = "../../etc".into()
            })
        })),
        BAD.0,
        BAD.1,
        "no valid hash",
    )
    .await;
    // Events can never be deleted.
    refused(
        bad(Box::new(|e| {
            let event = lines(e, "history/events.jsonl")[0].clone();
            let many: String = (0..10_001)
                .map(|i| {
                    let mut event = event.clone();
                    event["id"] = format!("01900000-0000-7000-8000-{i:012x}").into();
                    format!("{event}\n")
                })
                .collect();
            e.insert("history/events.jsonl".into(), many.into_bytes());
        })),
        BAD.0,
        BAD.1,
        "too many rows",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            edit_line(e, "history/events.jsonl", |r| {
                r["old_value"] = "x".repeat(5 << 20).into()
            })
        })),
        BAD.0,
        BAD.1,
        "too large",
    )
    .await;
    // Rows that break a rule of the database: a CHECK, a foreign key and a trigger.
    refused(
        bad(Box::new(|e| {
            edit_line(e, "graph/nodes.jsonl", |r| {
                r["lifecycle"] = "made-up".into()
            })
        })),
        BAD.0,
        BAD.1,
        "damaged",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            edit_line(e, "graph/edges.jsonl", |r| r["to_id"] = "nowhere".into())
        })),
        BAD.0,
        BAD.1,
        "damaged",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            edit_line(e, "boards/boards.jsonl", |r| {
                r["source_board_ids"] = json!(["x"])
            })
        })),
        BAD.0,
        BAD.1,
        "damaged",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            edit_line(e, "journal/entries.jsonl", |r| {
                r["created_at"] = "soon".into()
            })
        })),
        BAD.0,
        BAD.1,
        "wrong created_at",
    )
    .await;
    refused(
        bad(Box::new(|e| {
            edit_line(e, "boards/elements.jsonl", |r| {
                r["board_id"] = "01900000-0000-7000-8000-00000000dead".into()
            })
        })),
        BAD.0,
        BAD.1,
        "a board that is not in it",
    )
    .await;
    // The scene.
    let scene = |bytes: Vec<u8>| {
        changed(&file, |e| {
            e.insert("scene/scene.loro".into(), bytes);
        })
    };
    refused(
        scene(b"loro\0\0\0 garbage".to_vec()),
        BAD.0,
        BAD.1,
        "scene cannot be read",
    )
    .await;
    refused(
        scene(snapshot(|d| d.get_map("anything").insert("a", 1).unwrap())),
        BAD.0,
        BAD.1,
        "not a scene",
    )
    .await;
    let shallow = {
        let doc = LoroDoc::new();
        doc.get_map("tokens").insert("a", 1).unwrap();
        doc.commit();
        doc.export(ExportMode::state_only(None)).unwrap()
    };
    refused(scene(shallow), BAD.0, BAD.1, "not whole").await;
    refused(
        scene(snapshot(|d| {
            let tree = d.get_tree("scene");
            let mut parent = loro::TreeParentId::Root;
            for _ in 0..1000 {
                parent = loro::TreeParentId::Node(tree.create(parent).unwrap());
            }
        })),
        BAD.0,
        BAD.1,
        "nested too deeply",
    )
    .await;
    refused(
        scene(snapshot(|d| {
            let mut value = loro::LoroValue::Null;
            for _ in 0..200 {
                value = vec![value].into();
            }
            d.get_map("tokens").insert("a", value).unwrap();
        })),
        BAD.0,
        BAD.1,
        "nested too deeply",
    )
    .await;
    // Too many entries, said by the end record before anything is read.
    let mut many = file.clone();
    let end = many.len() - 22;
    many[end + 12..end + 16].copy_from_slice(&(200_u32 << 20).to_le_bytes());
    refused(many, BAD.0, BAD.1, "too many entries").await;
    // The real end record hidden before the part that is looked at.
    let mut hidden = file.clone();
    hidden.extend(vec![0; 200_000]);
    let mut decoy = file[file.len() - 22..].to_vec();
    decoy[16..20].copy_from_slice(&u32::MAX.to_le_bytes()[..]);
    hidden.extend(decoy);
    refused(hidden, BAD.0, BAD.1, "not a cboard project file").await;
}

#[tokio::test]
async fn names_in_the_zip_are_never_used_as_paths() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let file = export(&mut a, &p).await;
    let marker = format!("escaped-{p}");
    let file = changed(&file, |e| {
        for name in [
            format!("../{marker}"),
            format!("assets/../../{marker}"),
            format!("C:/{marker}"),
        ] {
            e.insert(name, b"x".to_vec());
        }
    });
    let mut b = TestApp::new();
    b.login().await;
    imported(&mut b, file).await;
    assert!(!std::env::temp_dir().join(&marker).exists());
}

#[tokio::test]
async fn a_person_cannot_own_too_many_projects() {
    let mut a = TestApp::new();
    a.login().await;
    let p = a.project("Alpha").await;
    let file = export(&mut a, &p).await;
    for i in 1..cboard_storage::projects::MAX_OWNED_PROJECTS {
        a.project(&format!("P{i}")).await;
    }
    let before = counts(&a);
    let r = import(&mut a, file).await;
    assert_eq!((r.status, r.error().0.as_str()), (409, "CONFLICT"));
    assert_eq!(counts(&a), before);
}

#[tokio::test]
async fn only_the_owner_at_the_app_may_export_or_import() {
    let mut a = TestApp::new();
    a.login().await;
    let p = a.project("Alpha").await;
    let other = a.other_user("Else");
    let (theirs, _, _) = a.project_of(&other, "Theirs", "private");
    let path = format!("/v1/projects/{p}/export");

    let r = a.get(&format!("/v1/projects/{theirs}/export")).await;
    assert_eq!(r.status, 404);
    a.set_role(&theirs, &a.user.clone(), Some("editor"));
    let r = a.get(&format!("/v1/projects/{theirs}/export")).await;
    assert_eq!(r.status, 403);

    let token = issue(&mut a, &p, &["graph:read"], 1).await;
    let mut req = a.request("GET", &path, None);
    req.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    assert_eq!(a.send(req).await.status, 403);
    let mut req = a.request("GET", &path, None);
    req.headers_mut()
        .insert("sec-fetch-site", "cross-site".parse().unwrap());
    assert_eq!(a.send(req).await.status, 403);

    // Archived projects can be exported.
    ok(&mut a, &format!("/v1/projects/{p}/archive"), json!({})).await;
    let file = export(&mut a, &p).await;

    let mut req = a.request("POST", "/v1/projects/import", None);
    *req.body_mut() = Body::from(file.clone());
    req.headers_mut()
        .insert(header::CONTENT_TYPE, "application/zip".parse().unwrap());
    req.headers_mut().remove("x-cboard-csrf");
    let r = a.send(req).await;
    assert_eq!((r.status, r.error().0.as_str()), (403, "CSRF_REJECTED"));
    let mut req = a.request("POST", "/v1/projects/import", None);
    *req.body_mut() = Body::from(file.clone());
    req.headers_mut()
        .insert(header::CONTENT_TYPE, "application/zip".parse().unwrap());
    req.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    assert_eq!(a.send(req).await.status, 403);
    let mut req = a.request("POST", "/v1/projects/import", None);
    *req.body_mut() = Body::from(file);
    assert_eq!(a.send(req).await.status, 415);
}

#[tokio::test]
async fn an_imported_project_can_be_shared() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    let file = export(&mut a, &p).await;
    let mut b = TestApp::new();
    b.login().await;
    let id = imported(&mut b, file).await;

    let relay_dir = cboard_testdir::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = cboard_relay::build_router(cboard_relay::RelayConfig {
        db_path: relay_dir.path().join("relay.db"),
        admin_key: None,
    })
    .unwrap();
    tokio::spawn(
        async move { cboard_relay::serve(listener, router, std::future::pending()).await },
    );
    let shared = ok(
        &mut b,
        &format!("/v1/projects/{id}/sync/share"),
        json!({"relay_url": url}),
    )
    .await;

    let mut c = TestApp::new();
    c.login().await;
    ok(
        &mut c,
        "/v1/sync/join",
        json!({"invite_uri": shared["invite_uri"]}),
    )
    .await;
    let titles = |app: &TestApp| -> Vec<String> {
        let conn = app.db.reader().unwrap();
        let mut st = conn
            .prepare("SELECT title FROM scene_nodes WHERE project_id = ?1 ORDER BY node_id")
            .unwrap();
        st.query_map([&id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    for _ in 0..600 {
        if titles(&c) == titles(&b) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!titles(&b).is_empty());
    assert_eq!(titles(&c), titles(&b));
}

#[tokio::test]
async fn the_version_1_fixture_still_imports() {
    let mut b = TestApp::new();
    b.login().await;
    let id = imported(&mut b, std::fs::read(FIXTURE).unwrap()).await;
    let conn = b.db.reader().unwrap();
    let one = |sql: &str| -> String { conn.query_row(sql, [&id], |r| r.get(0)).unwrap() };
    assert_eq!(one("SELECT title FROM projects WHERE id = ?1"), "Alpha");
    assert_eq!(
        one("SELECT n.body FROM graph_node_heads h JOIN graph_nodes n
               ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
             WHERE h.project_id = ?1 AND n.type = 'question'"),
        "Question body, revised"
    );
    assert!(
        one("SELECT text FROM scene_nodes WHERE project_id = ?1 AND text LIKE 'Kept%'")
            .starts_with("Kept sentence about [[cite:")
    );
    assert_eq!(
        one("SELECT json_extract(data, '$.text') FROM whiteboard_elements e JOIN whiteboards w ON w.id = e.board_id
             WHERE w.project_id = ?1"),
        "Kept element"
    );
    assert_eq!(
        one("SELECT CAST(count(*) AS TEXT) FROM project_assets WHERE project_id = ?1"),
        "3"
    );
    assert_eq!(
        one("SELECT CAST(count(*) AS TEXT) FROM journal_entries WHERE project_id = ?1"),
        "2"
    );
}

/// Makes the fixture, once per format version. A later version of cboard must not run this.
#[tokio::test]
#[ignore = "writes tests/fixtures/project-v1.cboard"]
async fn write_the_version_1_fixture() {
    let mut a = TestApp::new();
    let p = seed(&mut a).await;
    std::fs::write(FIXTURE, export(&mut a, &p).await).unwrap();
}
