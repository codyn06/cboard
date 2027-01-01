//! The incremental projection against the projection as it was before #424, over random local edits
//! and hostile remote updates.

use super::*;
use crate::scene_store::{migrate_all, Origin, SceneStore};
use cboard_storage::Db;
use loro::{ExportMode, LoroDoc};
use rusqlite::params;
use std::sync::Arc;

const P: &str = "019a4000-0000-7000-8000-0000000000aa";

/// Pending DFS visit: (node, parent, parent kind, parent valid, depth, position).
type Visit = (
    TreeID,
    Option<TreeID>,
    Option<SceneNodeKind>,
    bool,
    i64,
    i64,
);

/// `project` as it was before #424: every live node in tree order, plus the links of valid nodes.
/// A node is valid when its kind is known, it may sit under its parent, its parent is valid,
/// and it is the oldest node carrying its `legacy_id` (two independent legacy imports merged).
fn oracle(doc: &LoroDoc) -> (Vec<SceneRow>, Vec<LinkRow>) {
    let tree = doc.get_tree(SCENE_TREE);
    // Oldest node per legacy id wins (deterministic across peers: compare (peer, counter)).
    let mut winners: HashMap<String, TreeID> = HashMap::new();
    for id in tree.nodes() {
        if !alive(&tree, id) {
            continue;
        }
        if let Some(l) = tree
            .get_meta(id)
            .ok()
            .and_then(|m| meta_str(&m, "legacy_id"))
        {
            let e = winners.entry(l).or_insert(id);
            if (id.peer, id.counter) < (e.peer, e.counter) {
                *e = id;
            }
        }
    }
    let repo_docs = repo_doc_winners(&tree);
    let mut rows = Vec::new();
    let mut links = Vec::new();
    let mut stack: Vec<Visit> = Vec::new();
    let roots = tree.roots();
    for (i, r) in roots.iter().enumerate().rev() {
        stack.push((*r, None, None, true, 0, i as i64));
    }
    while let Some((id, parent, parent_kind, parent_valid, depth, position)) = stack.pop() {
        let Ok(m) = tree.get_meta(id) else { continue };
        let kind_str = meta_str(&m, "kind").unwrap_or_default();
        let kind = SceneNodeKind::parse(&kind_str);
        let meta = meta_json(&m);
        let text = meta_text(&m).map(|t| t.to_string()).unwrap_or_default();
        let legacy_id = meta_str(&m, "legacy_id");
        let unique = legacy_id
            .as_ref()
            .is_none_or(|l| winners.get(l) == Some(&id));
        let valid = parent_valid
            && unique
            && kind.is_some_and(|k| {
                k.allowed_under(parent_kind)
                    && (k != SceneNodeKind::JournalDay
                        || meta
                            .get("date")
                            .and_then(Value::as_str)
                            .is_some_and(valid_journal_day))
                    && (k != SceneNodeKind::RepoDoc
                        || meta
                            .get("path")
                            .and_then(Value::as_str)
                            .and_then(|p| repo_docs.get(p))
                            == Some(&id))
            });
        if valid && !text.is_empty() {
            for l in parse_links(&text) {
                links.push(LinkRow {
                    source: id.to_string(),
                    kind: l.kind,
                    target: l.target,
                });
            }
        }
        rows.push(SceneRow {
            node_id: id.to_string(),
            parent_id: parent.map(|p| p.to_string()),
            kind: kind_str,
            position,
            depth,
            title: kind.map(|k| title_for(k, &meta, &text)).unwrap_or_default(),
            text,
            meta: Value::Object(meta),
            legacy_id,
            valid,
        });
        if let Some(children) = tree.children(id) {
            for (i, c) in children.iter().enumerate().rev() {
                stack.push((*c, Some(id), kind, valid, depth + 1, i as i64));
            }
        }
    }
    links.sort();
    links.dedup();
    (rows, links)
}

fn new_db() -> Arc<Db> {
    let db = Db::open_in_memory().unwrap();
    migrate_all(&db).unwrap();
    db.writer()
        .execute_batch(&format!(
            "INSERT INTO users(id, display_name) VALUES ('u1', 'U');
             INSERT INTO projects(id, title, visibility, owner_id) VALUES ('{P}', 'P', 'private', 'u1');"
        ))
        .unwrap();
    Arc::new(db)
}

/// The stored rows, links, search index and backlinks are what the old projection gives.
async fn assert_exact(db: &Db, store: &SceneStore, step: &str) {
    let doc = store.read(P, |d| d.fork()).await.unwrap();
    let (mut rows, links) = oracle(&doc);
    rows.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    let conn = db.writer();
    let mut st = conn
        .prepare(
            "SELECT node_id, parent_id, kind, position, depth, title, text, meta, legacy_id, valid
               FROM scene_nodes WHERE project_id = ?1 ORDER BY node_id",
        )
        .unwrap();
    let stored: Vec<SceneRow> = st
        .query_map([P], |r| {
            Ok(SceneRow {
                node_id: r.get(0)?,
                parent_id: r.get(1)?,
                kind: r.get(2)?,
                position: r.get(3)?,
                depth: r.get(4)?,
                title: r.get(5)?,
                text: r.get(6)?,
                meta: serde_json::from_str(&r.get::<_, String>(7)?).unwrap(),
                legacy_id: r.get(8)?,
                valid: r.get::<_, i64>(9)? == 1,
            })
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(stored, rows, "rows after {step}");
    let valid: HashSet<&str> = rows
        .iter()
        .filter(|r| r.valid)
        .map(|r| r.node_id.as_str())
        .collect();
    let mut st = conn
        .prepare(
            "SELECT source_node_id, link_kind, target, target_layer FROM scene_links
              WHERE project_id = ?1 ORDER BY 1, 2, 3",
        )
        .unwrap();
    let got: Vec<(String, String, String, String)> = st
        .query_map([P], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut want: Vec<_> = links
        .iter()
        .map(|l| {
            let layer = if valid.contains(l.target.as_str()) {
                "scene"
            } else {
                "unknown"
            };
            (
                l.source.clone(),
                l.kind.as_str().to_owned(),
                l.target.clone(),
                layer.to_owned(),
            )
        })
        .collect();
    want.sort();
    assert_eq!(got, want, "links after {step}");
    let indexed: i64 = conn
        .query_row("SELECT count(*) FROM scene_nodes_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(indexed as usize, valid.len(), "search rows after {step}");
    for r in rows.iter().filter(|r| r.title.chars().count() >= 3) {
        let hit: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM scene_nodes_fts f JOIN scene_nodes n ON n.rowid = f.rowid
                   WHERE scene_nodes_fts MATCH ?1 AND n.node_id = ?2)",
                params![format!("title:\"{}\"", r.title.replace('"', "\"\"")), r.node_id],
                |x| x.get(0),
            )
            .unwrap();
        assert_eq!(hit, r.valid, "search for {:?} after {step}", r.title);
    }
    let mut back: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for l in &links {
        back.entry(l.target.clone())
            .or_default()
            .push(json!({"source": l.source, "kind": l.kind.as_str()}));
    }
    let want: BTreeMap<String, String> = back
        .into_iter()
        .map(|(k, v)| (k, Value::Array(v).to_string()))
        .collect();
    let mut got = BTreeMap::new();
    let map = doc.get_map(BACKLINKS);
    map.for_each(|k, _| {
        got.insert(k.to_owned(), meta_str(&map, k).unwrap_or_default());
    });
    assert_eq!(got, want, "backlinks after {step}");
}

/// xorshift64: the same steps for the same seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> Option<T> {
        (!of.is_empty()).then(|| of[self.below(of.len())])
    }
}

const WORDS: [&str; 8] = [
    "alpha",
    "béta",
    "",
    "x",
    "gamma ray",
    "\u{1F600}",
    "delta\nline",
    "[[",
];
const KINDS: [SceneNodeKind; 9] = [
    SceneNodeKind::NotebookDoc,
    SceneNodeKind::SpatialCanvas,
    SceneNodeKind::RichBlock,
    SceneNodeKind::RichBlock,
    SceneNodeKind::Frame,
    SceneNodeKind::Group,
    SceneNodeKind::TextNode,
    SceneNodeKind::InkLayer,
    SceneNodeKind::JournalDay,
];

fn text(rng: &mut Rng, nodes: &[TreeID]) -> String {
    let word = WORDS[rng.below(WORDS.len())];
    match (rng.below(4), rng.pick(nodes)) {
        (0, Some(id)) => format!("{word} [[wikilink:{id}]]"),
        (1, Some(id)) => format!("[[cite:{id}]] {word} [[wikilink:{id}]] [[cite:{id}]]"),
        (2, _) => format!("{word} [[cite:src-{}]]", rng.below(3)),
        _ => word.to_owned(),
    }
}

fn live(doc: &LoroDoc) -> Vec<TreeID> {
    let tree = doc.get_tree(SCENE_TREE);
    let mut ids: Vec<TreeID> = tree
        .nodes()
        .into_iter()
        .filter(|&id| alive(&tree, id))
        .collect();
    ids.sort_by_key(|id| (id.peer, id.counter));
    ids
}

/// Operations as an app or agent sends them. Many are refused, and then the batch changes nothing.
fn local_ops(rng: &mut Rng, nodes: &[TreeID]) -> Vec<SceneOp> {
    (0..1 + rng.below(2))
        .filter_map(|i| {
            let any = rng.pick(nodes).map(|n| n.to_string());
            let op = match rng.below(8) {
                0..=2 => {
                    let kind = KINDS[rng.below(KINDS.len())];
                    let parent = (rng.below(4) > 0).then(|| any.clone()).flatten();
                    let mut meta = json!({"title": WORDS[rng.below(WORDS.len())]});
                    if kind == SceneNodeKind::JournalDay {
                        meta = json!({"date": format!("2026-12-{:02}", 1 + rng.below(28))});
                    }
                    let mut op = json!({"op": "create", "kind": kind.as_str(), "meta": meta,
                                        "client_id": format!("c{i}")});
                    if let Some(p) = parent {
                        op["parent"] = json!(p);
                    }
                    if rng.below(2) == 0 {
                        op["index"] = json!(rng.below(4));
                    }
                    if kind.has_text() {
                        op["text"] = json!(text(rng, nodes));
                    }
                    op
                }
                3 => json!({"op": "move", "node": any?, "index": rng.below(4),
                            "parent": rng.pick(nodes)?.to_string()}),
                4 => json!({"op": "delete", "node": any?}),
                5 => json!({"op": "set_meta", "node": any?, "key": "title",
                            "value": WORDS[rng.below(WORDS.len())]}),
                _ => json!({"op": "edit_text", "node": any?, "pos": 0, "delete": 0,
                            "insert": text(rng, nodes)}),
            };
            serde_json::from_value(op).ok()
        })
        .collect()
}

/// Changes another peer may send, with nothing checked: unknown kinds, wrong places, the same legacy
/// id or repository path twice, and its own backlinks. `tame` leaves out what makes the index start
/// again, so that long runs of incremental writes meet the rest.
fn hostile(rng: &mut Rng, doc: &LoroDoc, tame: bool) {
    let tree = doc.get_tree(SCENE_TREE);
    for _ in 0..1 + rng.below(5) {
        let nodes = live(doc);
        let any = rng.pick(&nodes);
        match (rng.below(10), any) {
            (0..=2, _) => {
                let parent = if rng.below(3) == 0 { None } else { any };
                let id = tree.create(TreeParentId::from(parent)).unwrap();
                let m = tree.get_meta(id).unwrap();
                let kind = match rng.below(6) {
                    0 => "Alien",
                    1 if !tame => "RepoDoc",
                    _ => KINDS[rng.below(KINDS.len())].as_str(),
                };
                m.insert("kind", kind).unwrap();
                m.insert("path", format!("docs/{}.md", rng.below(2)))
                    .unwrap();
                m.insert("date", ["2026-12-01", "someday"][rng.below(2)])
                    .unwrap();
                if rng.below(3) == 0 && !tame {
                    m.insert("legacy_id", format!("old-{}", rng.below(3)))
                        .unwrap();
                }
                let t = m.insert_container("text", LoroText::new()).unwrap();
                t.insert(0, &text(rng, &nodes)).unwrap();
            }
            (3 | 4, Some(id)) => {
                let _ = tree.mov(id, TreeParentId::from(rng.pick(&nodes)));
            }
            (5, Some(id)) => tree.delete(id).unwrap(),
            (6, Some(id)) => {
                let m = tree.get_meta(id).unwrap();
                match rng.below(4) {
                    0 => m.insert("kind", ["Alien", "Group", "RichBlock"][rng.below(3)]),
                    1 => m.insert("date", ["2026-12-02", "never"][rng.below(2)]),
                    2 if !tame => m.insert("legacy_id", format!("old-{}", rng.below(3))),
                    _ => m.insert("title", WORDS[rng.below(WORDS.len())]),
                }
                .unwrap();
            }
            (7, _) => {
                let key = any.map_or("src-0".to_owned(), |id| id.to_string());
                doc.get_map(BACKLINKS).insert(&key, "[]").unwrap();
            }
            (_, Some(id)) => {
                if let Some(t) = meta_text(&tree.get_meta(id).unwrap()) {
                    t.insert(0, &text(rng, &nodes)).unwrap();
                }
            }
            _ => {}
        }
    }
    doc.commit();
}

async fn random_edits(seeds: std::ops::Range<u64>, tame: bool) {
    let (mut partial, mut refused) = (0u64, 0u64);
    let count = seeds.end - seeds.start;
    for seed in seeds {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let db = new_db();
        let mut store = SceneStore::new(db.clone()).with_compact_after(5);
        // A peer that falls behind, so its changes meet concurrent ones.
        let peer = LoroDoc::new();
        peer.set_peer_id(seed + 10).unwrap();
        prepare_doc(&peer);
        // Whether the store has an index: not after a load, and a refused write loads again.
        let mut indexed = false;
        for step in 0..40 {
            // Now and then the log is merged, with or without a cut in the middle.
            match rng.below(8) {
                0 => {
                    store.merge_due(std::time::Duration::ZERO).unwrap();
                }
                1 => drop(store.prepare_merge(P).unwrap()),
                _ => {}
            }
            let doc = store.read(P, |d| d.fork()).await.unwrap();
            let name = format!("seed {seed} step {step}");
            let full = store.full_projections();
            let changed = match rng.below(12) {
                0..=6 => {
                    let ops = local_ops(&mut rng, &live(&doc));
                    let done = store.write_ops(P, &ops, Origin::Local).await;
                    refused += done.is_err() as u64;
                    indexed &= done.is_ok();
                    done.is_ok_and(|w| !w.update.is_empty())
                }
                7 if !tame => {
                    let path = format!("docs/{}.md", rng.below(3));
                    store.ensure_repo_doc(P, &path).await.unwrap().1
                }
                7 | 8 => {
                    store = SceneStore::new(db.clone()).with_compact_after(5);
                    indexed = false;
                    false
                }
                n => {
                    if n > 9 {
                        let all = doc.export(ExportMode::updates(&peer.oplog_vv())).unwrap();
                        peer.import(&all).unwrap();
                    }
                    hostile(&mut rng, &peer, tame);
                    let update = peer.export(ExportMode::updates(&doc.oplog_vv())).unwrap();
                    let done = store.import_remote(P, &update).await.unwrap();
                    !done.update.is_empty()
                }
            };
            let built = store.full_projections() > full;
            if tame && indexed {
                assert!(!built, "{name} built the whole projection");
            }
            partial += (changed && !built) as u64;
            indexed |= changed;
            assert_exact(&db, &store, &name).await;
        }
    }
    // The steps must reach the code they are for.
    let least = if tame { 8 } else { 3 };
    assert!(partial > least * count, "{partial} incremental writes");
    assert!(refused > 2 * count, "{refused} refused writes");
}

#[tokio::test]
async fn random_edits_leave_exactly_the_full_projection() {
    random_edits(1..21, true).await;
}

#[tokio::test]
async fn more_random_edits_leave_exactly_the_full_projection() {
    random_edits(21..41, true).await;
}

#[tokio::test]
async fn random_edits_with_repo_docs_and_legacy_ids_leave_exactly_the_full_projection() {
    random_edits(41..61, false).await;
}

#[tokio::test]
async fn a_small_edit_does_not_project_the_whole_scene() {
    let store = SceneStore::new(new_db());
    let ops = |v: Value| -> Vec<SceneOp> { serde_json::from_value(v).unwrap() };
    let made = store
        .write_ops(
            P,
            &ops(json!([
                {"op": "create", "kind": "NotebookDoc", "client_id": "n"},
                {"op": "create", "kind": "RichBlock", "client_id": "b", "parent": "$n", "text": "one"},
            ])),
            Origin::Local,
        )
        .await
        .unwrap()
        .created;
    let (notebook, block) = (&made[0].node_id, &made[1].node_id);
    assert_eq!(store.full_projections(), 1, "the first write after a load");
    for op in [
        json!({"op": "edit_text", "node": block, "pos": 0, "delete": 0, "insert": "x"}),
        json!({"op": "create", "kind": "RichBlock", "parent": notebook, "text": "two"}),
        json!({"op": "move", "node": block, "parent": notebook, "index": 1}),
        json!({"op": "set_meta", "node": notebook, "key": "title", "value": "T"}),
        json!({"op": "delete", "node": block}),
    ] {
        store
            .write_ops(P, &ops(json!([op])), Origin::Local)
            .await
            .unwrap();
    }
    let peer = store.read(P, |d| d.fork()).await.unwrap();
    peer.set_peer_id(7).unwrap();
    let before = peer.oplog_vv();
    let tree = peer.get_tree(SCENE_TREE);
    let id = TreeID::try_from(notebook.as_str()).unwrap();
    tree.get_meta(id)
        .unwrap()
        .insert("title", "Theirs")
        .unwrap();
    peer.commit();
    let update = peer.export(ExportMode::updates(&before)).unwrap();
    store.import_remote(P, &update).await.unwrap();
    assert_eq!(store.full_projections(), 1, "no later write built it again");
}

/// Sends what `change` does on another computer, and checks the stored projection after it.
async fn from_peer(db: &Db, store: &SceneStore, step: &str, change: impl FnOnce(&LoroTree)) {
    let peer = store.read(P, |d| d.fork()).await.unwrap();
    peer.set_peer_id(99).unwrap();
    let before = peer.oplog_vv();
    change(&peer.get_tree(SCENE_TREE));
    peer.commit();
    let update = peer.export(ExportMode::updates(&before)).unwrap();
    store.import_remote(P, &update).await.unwrap();
    assert_exact(db, store, step).await;
}

fn add(tree: &LoroTree, parent: Option<TreeID>, meta: &[(&str, &str)], text: &str) -> TreeID {
    let id = tree.create(TreeParentId::from(parent)).unwrap();
    let m = tree.get_meta(id).unwrap();
    for (k, v) in meta {
        m.insert(k, *v).unwrap();
    }
    let t = m.insert_container("text", LoroText::new()).unwrap();
    t.insert(0, text).unwrap();
    id
}

fn set(tree: &LoroTree, id: TreeID, key: &str, value: &str) {
    tree.get_meta(id).unwrap().insert(key, value).unwrap();
}

async fn is_valid(store: &SceneStore, id: TreeID) -> bool {
    let rows = store.read(P, |d| oracle(d).0).await.unwrap();
    rows.iter().any(|r| r.node_id == id.to_string() && r.valid)
}

#[tokio::test]
async fn nodes_follow_the_validity_of_the_nodes_above_them() {
    let db = new_db();
    let store = SceneStore::new(db.clone());
    let ids = std::cell::OnceCell::new();
    from_peer(&db, &store, "the first write", |t| {
        let day = add(
            t,
            None,
            &[("kind", "JournalDay"), ("date", "2026-12-01")],
            "",
        );
        let entry = add(
            t,
            Some(day),
            &[("kind", "JournalEntry")],
            "see [[cite:src-1]]",
        );
        let book = add(t, None, &[("kind", "NotebookDoc")], "");
        let page = add(t, Some(book), &[("kind", "SpatialCanvas")], "");
        let block = add(
            t,
            Some(page),
            &[("kind", "RichBlock")],
            "see [[cite:src-2]]",
        );
        ids.set((day, entry, book, page, block)).unwrap();
    })
    .await;
    let (day, entry, book, page, block) = *ids.get().unwrap();
    assert!(is_valid(&store, entry).await && is_valid(&store, block).await);
    let full = store.full_projections();

    from_peer(&db, &store, "a bad date", |t| {
        set(t, day, "date", "someday")
    })
    .await;
    assert!(!is_valid(&store, entry).await);
    from_peer(&db, &store, "a good date", |t| {
        set(t, day, "date", "2026-12-02")
    })
    .await;
    assert!(is_valid(&store, entry).await);
    from_peer(&db, &store, "an unknown kind above", |t| {
        set(t, book, "kind", "Alien")
    })
    .await;
    assert!(!is_valid(&store, block).await, "two levels down");
    from_peer(&db, &store, "a new node under it", |t| {
        add(t, Some(page), &[("kind", "RichBlock")], "[[cite:src-3]]");
    })
    .await;
    from_peer(&db, &store, "the known kind again", |t| {
        set(t, book, "kind", "NotebookDoc")
    })
    .await;
    assert!(is_valid(&store, block).await);
    from_peer(&db, &store, "a place its kind may not have", |t| {
        t.mov(page, day).unwrap()
    })
    .await;
    assert!(!is_valid(&store, block).await);
    from_peer(&db, &store, "moved back while its parent changes", |t| {
        t.mov(page, book).unwrap();
        set(t, book, "kind", "Alien");
        t.mov(entry, book).unwrap();
    })
    .await;
    from_peer(&db, &store, "deleted, but for one child", |t| {
        set(t, book, "kind", "NotebookDoc");
        t.mov(block, book).unwrap();
        t.delete(page).unwrap();
    })
    .await;
    assert_eq!(store.full_projections(), full, "all of it incremental");
}

#[tokio::test]
async fn another_node_counts_when_the_one_with_its_legacy_id_goes() {
    let db = new_db();
    let store = SceneStore::new(db.clone());
    let ids = std::cell::OnceCell::new();
    let old = [("kind", "NotebookDoc"), ("legacy_id", "old-1")];
    from_peer(&db, &store, "the same legacy id twice", |t| {
        ids.set((add(t, None, &old, ""), add(t, None, &old, "")))
            .unwrap();
    })
    .await;
    let (first, second) = *ids.get().unwrap();
    assert!(is_valid(&store, first).await && !is_valid(&store, second).await);
    from_peer(
        &db,
        &store,
        "a title for the one that does not count",
        |t| set(t, second, "title", "Second"),
    )
    .await;
    from_peer(&db, &store, "the first deleted", |t| {
        t.delete(first).unwrap()
    })
    .await;
    assert!(is_valid(&store, second).await);
    from_peer(&db, &store, "a third with that id", |t| {
        add(t, None, &old, "");
    })
    .await;
    from_peer(&db, &store, "another id", |t| {
        set(t, second, "legacy_id", "old-2")
    })
    .await;
}
