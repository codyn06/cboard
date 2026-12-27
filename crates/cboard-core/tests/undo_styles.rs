//! Undo and redo of style operations (#410).

use cboard_core::{
    scene::{SceneNodeKind, SceneOp},
    undo::{MarkRun, NodeState, SceneSnapshot, UndoHistory},
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

#[derive(Default)]
struct Fake {
    styles: BTreeMap<String, Value>,
    meta: Map<String, Value>,
}

impl SceneSnapshot for Fake {
    fn node(&self, id: &str) -> Option<NodeState> {
        (id == "1@1").then(|| NodeState {
            kind: SceneNodeKind::VectorPath,
            parent: None,
            meta: self.meta.clone(),
            text: None,
        })
    }
    fn children(&self, _parent: Option<&str>) -> Vec<String> {
        Vec::new()
    }
    fn mark_runs(&self, _node: &str, _key: &str) -> Vec<MarkRun> {
        Vec::new()
    }
    fn style(&self, name: &str) -> Option<Value> {
        self.styles.get(name).cloned()
    }
}

impl Fake {
    fn with(name: &str, value: &str) -> Self {
        Self {
            styles: BTreeMap::from([(name.to_owned(), json!(value))]),
            ..Self::default()
        }
    }

    /// The effect of the server applying `ops`, for the keys these tests read.
    fn apply(&mut self, ops: &[SceneOp]) {
        for op in ops {
            match op {
                SceneOp::SetStyle { name, value } => {
                    self.styles.insert(name.clone(), value.clone());
                }
                SceneOp::RenameStyle { name, to } => {
                    let v = self.styles.remove(name).unwrap();
                    self.styles.insert(to.clone(), v);
                }
                SceneOp::DeleteStyle { name } => {
                    self.styles.remove(name);
                }
                SceneOp::SetMeta { key, value, .. } if value.is_null() => {
                    self.meta.remove(key);
                }
                SceneOp::SetMeta { key, value, .. } => {
                    self.meta.insert(key.clone(), value.clone());
                }
                _ => panic!("unexpected {op:?}"),
            }
        }
    }
}

fn ops(v: Value) -> Vec<SceneOp> {
    serde_json::from_value(v).unwrap()
}

/// Records `batch`, applies it, and returns what undo and redo send.
fn round_trip(scene: &mut Fake, batch: Value) -> (Value, Value) {
    let batch = ops(batch);
    let mut history = UndoHistory::new();
    let pending = history.capture(scene, &batch).unwrap();
    scene.apply(&batch);
    history.record(pending, &[]).unwrap();
    let undo = history.undo(scene).unwrap().expect("an undo");
    scene.apply(&undo.ops);
    let redo = history.redo(scene).unwrap().expect("a redo");
    scene.apply(&redo.ops);
    (
        serde_json::to_value(undo.ops).unwrap(),
        serde_json::to_value(redo.ops).unwrap(),
    )
}

#[test]
fn a_style_edit_rename_and_delete_are_undone_by_the_opposite_operation() {
    let mut scene = Fake::with("a", "#111111");
    let edit = json!([{"op":"set_style","name":"a","value":"#222222"}]);
    let (undo, redo) = round_trip(&mut scene, edit.clone());
    assert_eq!(
        undo,
        json!([{"op":"set_style","name":"a","value":"#111111"}])
    );
    assert_eq!(redo, edit);

    let rename = json!([{"op":"rename_style","name":"a","to":"b"}]);
    let (undo, redo) = round_trip(&mut scene, rename.clone());
    assert_eq!(undo, json!([{"op":"rename_style","name":"b","to":"a"}]));
    assert_eq!(redo, rename);

    let delete = json!([{"op":"delete_style","name":"b"}]);
    let (undo, redo) = round_trip(&mut scene, delete.clone());
    assert_eq!(
        undo,
        json!([{"op":"set_style","name":"b","value":"#222222"}])
    );
    assert_eq!(redo, delete);
}

#[test]
fn making_a_style_from_a_layer_is_one_step_taken_back_in_reverse() {
    let mut scene = Fake::default();
    scene.meta.insert("fill".into(), json!("#111111"));
    let (undo, _) = round_trip(
        &mut scene,
        json!([
            {"op":"set_style","name":"a","value":"#111111"},
            {"op":"set_meta","node":"1@1","key":"fill_style",
             "value":{"name":"a","value":"#111111"}},
        ]),
    );
    assert_eq!(
        undo,
        json!([
            {"op":"set_meta","node":"1@1","key":"fill_style","value":null},
            {"op":"delete_style","name":"a"},
        ])
    );
}

#[test]
fn a_style_someone_else_changed_since_is_left_alone() {
    let mut scene = Fake::with("a", "#111111");
    let batch = ops(json!([{"op":"set_style","name":"a","value":"#222222"}]));
    let mut history = UndoHistory::new();
    let pending = history.capture(&scene, &batch).unwrap();
    scene.apply(&batch);
    history.record(pending, &[]).unwrap();
    scene.styles.insert("a".into(), json!("#333333"));
    assert!(history.undo(&scene).unwrap().is_none());
}
