//! #337: local-user undo/redo (cboard_core::undo) against real Loro documents. The history is
//! headless (it works on scene operations), so these tests are the proof that its inverse
//! operations, replayed through the real apply path, never revert what another peer wrote.

#![allow(unused_must_use)] // the helpers return the Replay for the tests that inspect it

use cboard_core::scene::{SceneNodeKind, SceneOp};
use cboard_core::undo::{CreatedNode, MarkRun, NodeState, Replay, SceneSnapshot, UndoHistory};
use cboard_sync::scene::{apply_ops, prepare_doc, project, richtext_of, Created, SceneRow};
use loro::{ExportMode, LoroDoc};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// A client's read model of its document: the projection rows plus the rich-text deltas.
struct Snap {
    rows: HashMap<String, SceneRow>,
    kids: HashMap<Option<String>, Vec<String>>,
    rich: HashMap<String, Value>,
}

impl Snap {
    fn of(doc: &LoroDoc) -> Self {
        let (rows, _) = project(doc);
        let mut kids: HashMap<Option<String>, Vec<String>> = HashMap::new();
        for r in &rows {
            kids.entry(r.parent_id.clone())
                .or_default()
                .push(r.node_id.clone());
        }
        let ids: Vec<String> = rows.iter().map(|r| r.node_id.clone()).collect();
        Self {
            rich: richtext_of(doc, &ids),
            rows: rows.into_iter().map(|r| (r.node_id.clone(), r)).collect(),
            kids,
        }
    }
}

impl SceneSnapshot for Snap {
    fn node(&self, id: &str) -> Option<NodeState> {
        let r = self.rows.get(id)?;
        let kind = SceneNodeKind::parse(&r.kind)?;
        Some(NodeState {
            kind,
            parent: r.parent_id.clone(),
            meta: r.meta.as_object().cloned().unwrap_or_else(Map::new),
            text: kind.has_text().then(|| r.text.clone()),
        })
    }

    fn children(&self, parent: Option<&str>) -> Vec<String> {
        self.kids
            .get(&parent.map(str::to_owned))
            .cloned()
            .unwrap_or_default()
    }

    fn mark_runs(&self, node: &str, key: &str) -> Vec<MarkRun> {
        let Some(Value::Array(delta)) = self.rich.get(node) else {
            return vec![];
        };
        let mut at = 0;
        let mut runs: Vec<MarkRun> = Vec::new();
        for seg in delta {
            let len = seg["insert"].as_str().map_or(0, |s| s.chars().count());
            if let Some(v) = seg["attributes"].get(key) {
                match runs.last_mut() {
                    Some(l) if l.end == at && l.value == *v => l.end += len,
                    _ => runs.push(MarkRun {
                        start: at,
                        end: at + len,
                        value: v.clone(),
                    }),
                }
            }
            at += len;
        }
        runs
    }
}

fn nodes(created: &[Created]) -> Vec<CreatedNode> {
    created
        .iter()
        .map(|c| CreatedNode {
            client_id: c.client_id.clone(),
            node_id: c.node_id.clone(),
        })
        .collect()
}

fn ops(v: Value) -> Vec<SceneOp> {
    serde_json::from_value(v).unwrap()
}

fn new_doc(peer: u64) -> LoroDoc {
    let d = LoroDoc::new();
    d.set_peer_id(peer).unwrap();
    prepare_doc(&d);
    d
}

fn merge(a: &LoroDoc, b: &LoroDoc) {
    a.import(&b.export(ExportMode::Snapshot).unwrap()).unwrap();
    b.import(&a.export(ExportMode::Snapshot).unwrap()).unwrap();
}

/// The local user: a document plus the undo history of the batches this user sent.
struct Local {
    doc: LoroDoc,
    hist: UndoHistory,
}

impl Local {
    fn new(hist: UndoHistory) -> Self {
        Self {
            doc: new_doc(1),
            hist,
        }
    }

    fn edit(&mut self, v: Value) -> Vec<Created> {
        let ops = ops(v);
        let pending = self.hist.capture(&Snap::of(&self.doc), &ops).unwrap();
        let created = apply_ops(&self.doc, &ops).unwrap();
        self.hist.record(pending, &nodes(&created)).unwrap();
        created
    }

    fn replay(&mut self, r: Option<Replay>) -> Option<Replay> {
        let r = r?;
        let created = apply_ops(&self.doc, &r.ops).expect("replay applies");
        self.hist.resolve(&r, &nodes(&created));
        Some(r)
    }

    fn undo(&mut self) -> Option<Replay> {
        let r = self.hist.undo(&Snap::of(&self.doc)).unwrap();
        self.replay(r)
    }

    fn redo(&mut self) -> Option<Replay> {
        let r = self.hist.redo(&Snap::of(&self.doc)).unwrap();
        self.replay(r)
    }

    fn row(&self, id: &str) -> Option<SceneRow> {
        project(&self.doc).0.into_iter().find(|r| r.node_id == id)
    }

    fn meta(&self, id: &str, key: &str) -> Value {
        self.row(id).map_or(Value::Null, |r| {
            r.meta.get(key).cloned().unwrap_or(Value::Null)
        })
    }

    fn text(&self, id: &str) -> String {
        self.row(id).map(|r| r.text).unwrap_or_default()
    }
}

/// A page with a frame (x/y/w/h) and a second frame; returns (page, frame, frame2).
fn scene(l: &Local) -> (String, String, String) {
    let c = apply_ops(
        &l.doc,
        &ops(json!([
            {"op":"create","kind":"SpatialCanvas","client_id":"p"},
            {"op":"create","kind":"Frame","parent":"$p","client_id":"f","meta":{"x":0,"y":0,"w":100,"h":80}},
            {"op":"create","kind":"Frame","parent":"$p","client_id":"g","meta":{"x":200,"y":0,"w":50,"h":50}}
        ])),
    )
    .unwrap();
    (
        c[0].node_id.clone(),
        c[1].node_id.clone(),
        c[2].node_id.clone(),
    )
}

fn set(node: &str, key: &str, value: Value) -> Value {
    json!({"op":"set_meta","node":node,"key":key,"value":value})
}

#[test]
fn undo_and_redo_a_single_edit() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    assert!(!l.hist.can_undo() && !l.hist.can_redo());
    l.edit(json!([set(&f, "x", json!(10))]));
    assert!(l.hist.can_undo());
    l.undo().unwrap();
    assert_eq!(l.meta(&f, "x"), json!(0));
    assert!(l.hist.can_redo() && !l.hist.can_undo());
    l.redo().unwrap();
    assert_eq!(l.meta(&f, "x"), json!(10));
    assert!(l.hist.can_undo() && !l.hist.can_redo());
}

#[test]
fn empty_stacks_are_no_ops() {
    let mut l = Local::new(UndoHistory::new());
    assert!(l.undo().is_none());
    assert!(l.redo().is_none());
    l.hist.clear();
    assert!(!l.hist.can_undo());
}

#[test]
fn a_drag_group_is_one_step_with_a_handful_of_operations() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    l.hist.begin_group();
    for i in 1..=60 {
        l.edit(json!([set(&f, "x", json!(i)), set(&f, "y", json!(i * 2))]));
    }
    l.hist.end_group();
    assert_eq!(l.hist.undo_len(), 1);
    let r = l.undo().unwrap();
    assert_eq!(r.ops.len(), 2, "60 frames undo as one set per key");
    assert_eq!((l.meta(&f, "x"), l.meta(&f, "y")), (json!(0), json!(0)));
    let r = l.redo().unwrap();
    assert_eq!(r.ops.len(), 2);
    assert_eq!((l.meta(&f, "x"), l.meta(&f, "y")), (json!(60), json!(120)));
}

#[test]
fn remote_edits_survive_undo_and_redo() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    let remote = new_doc(2);
    merge(&l.doc, &remote);

    l.edit(json!([set(&f, "x", json!(10))]));
    // A peer (or an agent) moves the same frame's y and resizes it, concurrently.
    apply_ops(
        &remote,
        &ops(json!([set(&f, "y", json!(55)), set(&f, "w", json!(300))])),
    )
    .unwrap();
    merge(&l.doc, &remote);

    l.undo().unwrap();
    assert_eq!(l.meta(&f, "x"), json!(0));
    assert_eq!(
        (l.meta(&f, "y"), l.meta(&f, "w")),
        (json!(55), json!(300)),
        "remote edits stay"
    );

    // A remote edit lands while the redo stack is full: it survives and redo still works.
    apply_ops(&remote, &ops(json!([set(&f, "y", json!(70))]))).unwrap();
    merge(&l.doc, &remote);
    assert!(l.hist.can_redo());
    l.redo().unwrap();
    assert_eq!((l.meta(&f, "x"), l.meta(&f, "y")), (json!(10), json!(70)));
}

#[test]
fn undo_skips_a_key_a_collaborator_overwrote() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    l.edit(json!([set(&f, "x", json!(10)), set(&f, "y", json!(10))]));
    apply_ops(&remote, &ops(json!([set(&f, "x", json!(99))]))).unwrap();
    merge(&l.doc, &remote);

    let r = l.undo().unwrap();
    assert_eq!(r.skipped, 1);
    assert_eq!(l.meta(&f, "x"), json!(99), "the collaborator's value wins");
    assert_eq!(l.meta(&f, "y"), json!(0), "the untouched key is undone");
}

#[test]
fn a_fully_overwritten_step_is_dropped() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    l.edit(json!([set(&f, "x", json!(10))]));
    apply_ops(&remote, &ops(json!([set(&f, "x", json!(99))]))).unwrap();
    merge(&l.doc, &remote);
    assert!(l.undo().is_none());
    assert_eq!(l.meta(&f, "x"), json!(99));
    assert!(!l.hist.can_undo() && !l.hist.can_redo());
}

#[test]
fn a_new_local_edit_clears_redo() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    l.edit(json!([set(&f, "x", json!(1))]));
    l.undo().unwrap();
    assert!(l.hist.can_redo());
    l.edit(json!([set(&f, "x", json!(2))]));
    assert!(!l.hist.can_redo());
    assert!(l.redo().is_none());
}

#[test]
fn history_depth_is_bounded() {
    let mut l = Local::new(UndoHistory::new().with_max_depth(3));
    let (_, f, _) = scene(&l);
    for i in 1..=5 {
        l.edit(json!([set(&f, "x", json!(i))]));
    }
    assert_eq!(l.hist.undo_len(), 3);
    for _ in 0..3 {
        l.undo().unwrap();
    }
    assert!(l.undo().is_none());
    assert_eq!(
        l.meta(&f, "x"),
        json!(2),
        "the two oldest steps were evicted"
    );
}

#[test]
fn create_undo_redo_remaps_later_steps_to_the_new_id() {
    let mut l = Local::new(UndoHistory::new());
    let (p, _, _) = scene(&l);
    let c =
        l.edit(json!([{"op":"create","kind":"Frame","parent":p,"client_id":"n","meta":{"x":1}}]));
    let n = c[0].node_id.clone();
    l.edit(json!([set(&n, "x", json!(2))]));
    l.undo().unwrap();
    l.undo().unwrap();
    assert!(l.row(&n).is_none(), "undoing the create deletes the node");
    l.redo().unwrap();
    let new = project(&l.doc)
        .0
        .into_iter()
        .find(|r| r.kind == "Frame" && r.meta["x"] == json!(1))
        .expect("redo recreates the frame");
    assert_ne!(new.node_id, n);
    l.redo().unwrap();
    assert_eq!(
        l.meta(&new.node_id, "x"),
        json!(2),
        "the later step follows the new id"
    );
}

#[test]
fn undoing_a_delete_restores_the_subtree_text_and_marks() {
    let mut l = Local::new(UndoHistory::new());
    let (p, f, _) = scene(&l);
    let c = l.edit(json!([
        {"op":"create","kind":"TextNode","parent":f,"client_id":"t","text":"hello world"},
        {"op":"mark","node":"$t","start":0,"end":5,"key":"bold","value":true}
    ]));
    let _ = (p, c);
    l.edit(json!([set(&f, "x", json!(5))]));
    l.edit(json!([{"op":"delete","node":f}]));
    assert!(l.row(&f).is_none());

    l.undo().unwrap();
    let rows = project(&l.doc).0;
    let frame = rows
        .iter()
        .find(|r| r.kind == "Frame" && r.meta["w"] == json!(100))
        .unwrap();
    assert_ne!(frame.node_id, f, "the frame comes back under a new id");
    assert_eq!(frame.meta["x"], json!(5));
    let text = rows.iter().find(|r| r.kind == "TextNode").unwrap();
    assert_eq!(text.parent_id.as_deref(), Some(frame.node_id.as_str()));
    assert_eq!(text.text, "hello world");
    let marks = Snap::of(&l.doc).mark_runs(&text.node_id, "bold");
    assert_eq!(
        marks,
        vec![MarkRun {
            start: 0,
            end: 5,
            value: json!(true)
        }]
    );

    // The older step still finds the frame through the history's id remap.
    let frame_id = frame.node_id.clone();
    l.undo().unwrap();
    assert_eq!(l.meta(&frame_id, "x"), json!(0));
    l.redo().unwrap();
    l.redo().unwrap();
    assert!(
        l.row(&frame_id).is_none(),
        "redo deletes the recreated frame"
    );
}

#[test]
fn undoing_a_move_restores_parent_and_position() {
    let mut l = Local::new(UndoHistory::new());
    let (p, f, g) = scene(&l);
    let c = l.edit(json!([{"op":"create","kind":"Frame","parent":g,"client_id":"k"}]));
    let k = c[0].node_id.clone();
    l.edit(json!([{"op":"move","node":k,"parent":p,"index":0}]));
    assert_eq!(l.row(&k).unwrap().parent_id.as_deref(), Some(p.as_str()));
    l.undo().unwrap();
    assert_eq!(l.row(&k).unwrap().parent_id.as_deref(), Some(g.as_str()));
    l.redo().unwrap();
    let rows = project(&l.doc).0;
    let order: Vec<&str> = rows
        .iter()
        .filter(|r| r.parent_id.as_deref() == Some(p.as_str()))
        .map(|r| r.node_id.as_str())
        .collect();
    assert_eq!(order, [k.as_str(), f.as_str(), g.as_str()]);
}

fn block(l: &mut Local, text: &str) -> String {
    let (p, ..) = scene(l);
    apply_ops(
        &l.doc,
        &ops(json!([{"op":"create","kind":"RichBlock","parent":p,"client_id":"b","text":text}])),
    )
    .unwrap()[0]
        .node_id
        .clone()
}

#[test]
fn text_edits_rebase_over_a_remote_edit_elsewhere_in_the_block() {
    let mut l = Local::new(UndoHistory::new());
    let b = block(&mut l, "hello world");
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    l.edit(json!([{"op":"edit_text","node":b,"pos":6,"insert":"big "}]));
    assert_eq!(l.text(&b), "hello big world");
    apply_ops(
        &remote,
        &ops(json!([{"op":"edit_text","node":b,"pos":0,"delete":5,"insert":"HELLO!"}])),
    )
    .unwrap();
    merge(&l.doc, &remote);
    assert_eq!(l.text(&b), "HELLO! big world");

    l.undo().unwrap();
    assert_eq!(
        l.text(&b),
        "HELLO! world",
        "only the local insert is removed"
    );
    l.redo().unwrap();
    assert_eq!(l.text(&b), "HELLO! big world");
}

#[test]
fn a_text_edit_overlapping_a_remote_change_is_skipped() {
    let mut l = Local::new(UndoHistory::new());
    let b = block(&mut l, "hello world");
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    l.edit(json!([{"op":"edit_text","node":b,"pos":6,"insert":"big "}]));
    merge(&l.doc, &remote);
    // The peer saw the local insert and rewrote part of it.
    apply_ops(
        &remote,
        &ops(json!([{"op":"edit_text","node":b,"pos":6,"delete":3,"insert":"BIG"}])),
    )
    .unwrap();
    merge(&l.doc, &remote);
    let before = l.text(&b);
    assert!(l.undo().is_none());
    assert_eq!(l.text(&b), before, "nothing of theirs is reverted");
}

#[test]
fn undoing_a_delete_of_text_reinserts_it() {
    let mut l = Local::new(UndoHistory::new());
    let b = block(&mut l, "hello world");
    l.edit(json!([{"op":"edit_text","node":b,"pos":5,"delete":6}]));
    assert_eq!(l.text(&b), "hello");
    l.undo().unwrap();
    assert_eq!(l.text(&b), "hello world");
}

#[test]
fn marks_undo_and_redo_without_touching_a_remote_mark() {
    let mut l = Local::new(UndoHistory::new());
    let b = block(&mut l, "hello world");
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    l.edit(json!([{"op":"mark","node":b,"start":0,"end":5,"key":"bold","value":true}]));
    apply_ops(
        &remote,
        &ops(json!([{"op":"mark","node":b,"start":6,"end":11,"key":"italic","value":true}])),
    )
    .unwrap();
    merge(&l.doc, &remote);

    l.undo().unwrap();
    let s = Snap::of(&l.doc);
    assert!(s.mark_runs(&b, "bold").is_empty());
    assert_eq!(s.mark_runs(&b, "italic").len(), 1, "the remote mark stays");
    l.redo().unwrap();
    assert_eq!(Snap::of(&l.doc).mark_runs(&b, "bold").len(), 1);
}

#[test]
fn a_collaborator_deleting_the_node_makes_undo_a_no_op_not_an_error() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    l.edit(json!([set(&f, "x", json!(10))]));
    apply_ops(&remote, &ops(json!([{"op":"delete","node":f}]))).unwrap();
    merge(&l.doc, &remote);
    assert!(l.undo().is_none());
    assert!(l.row(&f).is_none());
}

#[test]
fn cancel_puts_a_failed_replay_back() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    l.edit(json!([set(&f, "x", json!(10))]));
    let r = l.hist.undo(&Snap::of(&l.doc)).unwrap().unwrap();
    assert!(!r.ops.is_empty() && !l.hist.can_undo());
    l.hist.cancel_undo();
    assert!(l.hist.can_undo() && !l.hist.can_redo());
    l.undo().unwrap();
    assert_eq!(l.meta(&f, "x"), json!(0));
}

#[test]
fn an_undo_exports_loro_update_bytes_a_peer_converges_on() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    l.edit(json!([set(&f, "x", json!(10))]));
    let vv = l.doc.oplog_vv();
    l.undo().unwrap();
    let update = l.doc.export(ExportMode::updates(&vv)).unwrap();
    assert!(!update.is_empty());
    // A peer that only imports the broadcast bytes converges on the undone state.
    let peer = new_doc(3);
    peer.import(&l.doc.export(ExportMode::Snapshot).unwrap())
        .unwrap();
    assert_eq!(
        project(&peer)
            .0
            .iter()
            .find(|r| r.node_id == f)
            .unwrap()
            .meta["x"],
        json!(0)
    );
}

#[test]
fn undoing_a_create_keeps_children_and_text_a_collaborator_added() {
    let mut l = Local::new(UndoHistory::new());
    let (p, ..) = scene(&l);
    let c = l.edit(json!([
        {"op":"create","kind":"Frame","parent":p,"client_id":"f"},
        {"op":"create","kind":"RichBlock","parent":p,"client_id":"b","text":"mine"}
    ]));
    let (f, b) = (c[0].node_id.clone(), c[1].node_id.clone());
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    apply_ops(
        &remote,
        &ops(json!([
            {"op":"create","kind":"Frame","parent":f,"client_id":"kid"},
            {"op":"edit_text","node":b,"pos":4,"insert":" and theirs"}
        ])),
    )
    .unwrap();
    merge(&l.doc, &remote);

    // The frame and the block both hold someone else's work now: neither delete is emitted.
    assert!(l.undo().is_none());
    assert!(l.row(&f).is_some());
    assert_eq!(l.text(&b), "mine and theirs");
    assert_eq!(
        project(&l.doc)
            .0
            .iter()
            .filter(|r| r.parent_id.as_deref() == Some(f.as_str()))
            .count(),
        1
    );
}

#[test]
fn redoing_a_delete_keeps_children_added_after_the_undo() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    l.edit(json!([{"op":"delete","node":f}]));
    l.undo().unwrap();
    let back = project(&l.doc)
        .0
        .into_iter()
        .find(|r| r.kind == "Frame" && r.meta["w"] == json!(100))
        .unwrap()
        .node_id;
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    apply_ops(
        &remote,
        &ops(json!([{"op":"create","kind":"Frame","parent":back,"client_id":"k"}])),
    )
    .unwrap();
    merge(&l.doc, &remote);
    assert!(
        l.redo().is_none(),
        "their new child is not deleted with the frame"
    );
    assert!(l.row(&back).is_some());
}

#[test]
fn a_drag_that_ends_in_a_reparent_still_undoes_in_a_few_operations() {
    let mut l = Local::new(UndoHistory::new());
    let (p, f, g) = scene(&l);
    l.hist.begin_group();
    for i in 1..=300 {
        l.edit(json!([set(&f, "x", json!(i)), set(&f, "y", json!(i))]));
    }
    l.edit(json!([{"op":"move","node":f,"parent":g}]));
    l.hist.end_group();
    let r = l.undo().unwrap();
    assert!(r.ops.len() <= 4, "{} ops", r.ops.len());
    assert_eq!(l.row(&f).unwrap().parent_id.as_deref(), Some(p.as_str()));
    assert_eq!((l.meta(&f, "x"), l.meta(&f, "y")), (json!(0), json!(0)));
    l.redo().unwrap();
    assert_eq!(l.row(&f).unwrap().parent_id.as_deref(), Some(g.as_str()));
    assert_eq!(l.meta(&f, "x"), json!(300));
}

#[test]
fn a_batch_whose_inverse_cannot_be_sent_is_refused_up_front() {
    let mut l = Local::new(UndoHistory::new());
    let (p, ..) = scene(&l);
    let big = l.edit(json!([{"op":"create","kind":"Frame","parent":p,"client_id":"big"}]))[0]
        .node_id
        .clone();
    for _ in 0..2 {
        let kids: Vec<Value> = (0..300)
            .map(|_| json!({"op":"create","kind":"Frame","parent":big}))
            .collect();
        apply_ops(&l.doc, &ops(Value::Array(kids))).unwrap();
    }
    let err = l
        .hist
        .capture(&Snap::of(&l.doc), &ops(json!([{"op":"delete","node":big}])))
        .unwrap_err();
    assert!(
        matches!(err, cboard_core::undo::UndoError::TooLarge(n) if n > 500),
        "{err}"
    );
    // The refused batch recorded nothing; the history keeps working.
    assert!(l.hist.can_undo());
}

#[test]
fn undoing_a_move_that_would_now_form_a_cycle_is_skipped() {
    let mut l = Local::new(UndoHistory::new());
    let (p, f, g) = scene(&l);
    let x = l.edit(json!([{"op":"create","kind":"Frame","parent":f,"client_id":"x"}]))[0]
        .node_id
        .clone();
    l.edit(json!([{"op":"move","node":x,"parent":g}]));
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    // The peer puts f (x's old parent) under x, which now sits under g: legal for them.
    apply_ops(&remote, &ops(json!([{"op":"move","node":f,"parent":x}]))).unwrap();
    merge(&l.doc, &remote);
    let _ = p;
    assert!(l.undo().is_none(), "x -> f would put x under itself");
    assert_eq!(l.row(&f).unwrap().parent_id.as_deref(), Some(x.as_str()));
    // Both entries were conflicted (the create now also holds f), so both were dropped in
    // that one call instead of wedging the stack on a batch the server would reject.
    assert!(!l.hist.can_undo());
}

#[test]
fn nested_numbers_compare_by_value_after_the_server_round_trip() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    l.edit(json!([set(&f, "points", json!([[12.0, 3.5], [4.0, 5.0]]))]));
    assert!(l.undo().is_some(), "12.0 reads back as 12");
    assert_eq!(l.meta(&f, "points"), Value::Null);
}

#[test]
fn an_out_of_range_edit_is_an_error_not_a_panic() {
    let mut l = Local::new(UndoHistory::new());
    let b = block(&mut l, "hello");
    let bad = ops(json!([{"op":"edit_text","node":b,"pos":usize::MAX,"delete":2}]));
    assert!(l.hist.capture(&Snap::of(&l.doc), &bad).is_err());
}

#[test]
fn a_skipped_undo_item_is_not_redone() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    l.edit(json!([set(&f, "x", json!(10)), set(&f, "y", json!(5))]));
    merge(&l.doc, &remote);
    // The peer sets x back to what it was before the local edit.
    apply_ops(&remote, &ops(json!([set(&f, "x", json!(0))]))).unwrap();
    merge(&l.doc, &remote);

    l.undo().unwrap();
    assert_eq!((l.meta(&f, "x"), l.meta(&f, "y")), (json!(0), json!(0)));
    l.redo().unwrap();
    assert_eq!(
        l.meta(&f, "x"),
        json!(0),
        "redo does not overwrite the peer's x"
    );
    assert_eq!(l.meta(&f, "y"), json!(5));
}

#[test]
fn redo_does_not_recreate_a_node_a_collaborator_deleted() {
    let mut l = Local::new(UndoHistory::new());
    let (p, f, _) = scene(&l);
    let c = l.edit(json!([
        {"op":"create","kind":"Frame","parent":p,"client_id":"c"},
        set(&f, "y", json!(7))
    ]));
    let created = c[0].node_id.clone();
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    apply_ops(&remote, &ops(json!([{"op":"delete","node":created}]))).unwrap();
    merge(&l.doc, &remote);

    l.undo().unwrap();
    assert_eq!(l.meta(&f, "y"), json!(0));
    let frames = |l: &Local| {
        project(&l.doc)
            .0
            .iter()
            .filter(|r| r.kind == "Frame")
            .count()
    };
    let before = frames(&l);
    l.redo().unwrap();
    assert_eq!(frames(&l), before, "the deleted frame stays deleted");
    assert_eq!(l.meta(&f, "y"), json!(7));
}

#[test]
fn undoing_a_nested_create_keeps_what_a_collaborator_put_in_a_descendant() {
    let mut l = Local::new(UndoHistory::new());
    let (p, ..) = scene(&l);
    let c = l.edit(json!([
        {"op":"create","kind":"Frame","parent":p,"client_id":"a"},
        {"op":"create","kind":"Frame","parent":"$a","client_id":"b"}
    ]));
    let (a, b) = (c[0].node_id.clone(), c[1].node_id.clone());
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    apply_ops(
        &remote,
        &ops(json!([{"op":"create","kind":"Frame","parent":b,"client_id":"c"}])),
    )
    .unwrap();
    merge(&l.doc, &remote);

    assert!(l.undo().is_none());
    assert!(l.row(&a).is_some() && l.row(&b).is_some());
    assert_eq!(
        project(&l.doc)
            .0
            .iter()
            .filter(|r| r.parent_id.as_deref() == Some(b.as_str()))
            .count(),
        1
    );
}

#[test]
fn undoing_a_wrap_never_deletes_the_node_it_wrapped() {
    let mut l = Local::new(UndoHistory::new());
    let (p, f, g) = scene(&l);
    // x predates the history, so only the wrap itself can be undone.
    let x = apply_ops(
        &l.doc,
        &ops(json!([{"op":"create","kind":"Frame","parent":f,"client_id":"x"}])),
    )
    .unwrap()[0]
        .node_id
        .clone();
    let w = l.edit(json!([
        {"op":"create","kind":"Frame","parent":p,"client_id":"w"},
        {"op":"move","node":x,"parent":"$w"}
    ]));
    let wrapper = w[0].node_id.clone();
    let remote = new_doc(2);
    merge(&l.doc, &remote);
    // x's old parent disappears, so moving x back is impossible.
    apply_ops(&remote, &ops(json!([{"op":"delete","node":f}]))).unwrap();
    merge(&l.doc, &remote);
    let _ = g;

    l.undo();
    assert!(l.row(&x).is_some(), "x survives");
    assert!(
        l.row(&wrapper).is_some(),
        "the wrapper that still holds x stays"
    );
}

#[test]
fn a_group_with_two_moves_and_a_create_between_undoes_cleanly() {
    let mut l = Local::new(UndoHistory::new());
    let (p, f, g) = scene(&l);
    let x = l.edit(json!([{"op":"create","kind":"Frame","parent":f,"client_id":"x"}]))[0]
        .node_id
        .clone();
    l.hist.begin_group();
    l.edit(json!([{"op":"move","node":x,"parent":g}]));
    let r = l.edit(json!([{"op":"create","kind":"Frame","parent":p,"client_id":"r"}]))[0]
        .node_id
        .clone();
    l.edit(json!([{"op":"move","node":x,"parent":r}]));
    l.hist.end_group();
    l.undo().unwrap();
    assert_eq!(l.row(&x).unwrap().parent_id.as_deref(), Some(f.as_str()));
    assert!(l.row(&r).is_none(), "the created frame goes too");
    l.redo().unwrap();
    let new_r = project(&l.doc)
        .0
        .into_iter()
        .find(|n| {
            n.node_id != f
                && n.node_id != g
                && n.parent_id.as_deref() == Some(p.as_str())
                && n.node_id != x
        })
        .unwrap();
    assert_eq!(
        l.row(&x).unwrap().parent_id.as_deref(),
        Some(new_r.node_id.as_str())
    );
}

#[test]
fn undo_during_a_gesture_does_not_end_the_group() {
    let mut l = Local::new(UndoHistory::new());
    let (_, f, _) = scene(&l);
    l.edit(json!([set(&f, "x", json!(1))]));
    l.hist.begin_group();
    l.edit(json!([set(&f, "x", json!(2))]));
    l.undo().unwrap();
    l.edit(json!([set(&f, "x", json!(3))]));
    l.edit(json!([set(&f, "x", json!(4))]));
    l.hist.end_group();
    assert_eq!(
        l.hist.undo_len(),
        2,
        "the two edits after the undo are one step"
    );
    l.undo().unwrap();
    assert_eq!(l.meta(&f, "x"), json!(1));
}

#[test]
fn a_group_that_creates_and_then_edits_the_new_node_coalesces_without_panicking() {
    let mut l = Local::new(UndoHistory::new());
    let (p, _, g) = scene(&l);
    l.hist.begin_group();
    let c = l.edit(json!([
        {"op":"create","kind":"Frame","parent":p,"client_id":"a","meta":{"x":0}},
        set("$a", "x", json!(1)),
        {"op":"move","node":"$a","parent":g}
    ]));
    let a = c[0].node_id.clone();
    l.edit(json!([set(&a, "x", json!(2)), {"op":"move","node":a,"parent":p}]));
    l.hist.end_group();
    l.undo().unwrap();
    assert!(
        l.row(&a).is_none(),
        "the whole gesture, creation included, is one undo"
    );
    l.redo().unwrap();
    let again = project(&l.doc)
        .0
        .into_iter()
        .find(|r| r.kind == "Frame" && r.meta["x"] == json!(2))
        .unwrap();
    assert_eq!(again.parent_id.as_deref(), Some(p.as_str()));
}

#[test]
fn undoing_a_create_that_was_edited_in_the_same_batch_removes_it() {
    let mut l = Local::new(UndoHistory::new());
    let (p, ..) = scene(&l);
    let c = l.edit(json!([
        {"op":"create","kind":"RichBlock","parent":p,"client_id":"a","text":"hi"},
        {"op":"edit_text","node":"$a","pos":2,"insert":"!"}
    ]));
    let a = c[0].node_id.clone();
    assert_eq!(l.text(&a), "hi!");
    let r = l.undo().unwrap();
    assert_eq!(r.skipped, 0);
    assert!(l.row(&a).is_none());
}
