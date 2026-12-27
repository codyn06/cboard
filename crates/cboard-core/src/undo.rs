//! Local-user undo/redo over scene operations (#337).
//!
//! Headless and storage-free: no Loro and no UI. Clients never hold the Loro document: they send [`SceneOp`]s to the
//! server, which applies them to a fork of its document under one peer id for every local and
//! agent write. A Loro `UndoManager` cannot tell those writers apart there, so undo works one
//! layer up: this history stores, for every batch the local user sent, the inverse operations and
//! the state each side expects, and replays them as ordinary operations through the same
//! transport (the server's reply carries the Loro update bytes to broadcast).
//!
//! Remote peer and agent edits never enter the stacks. Before an inverse operation is emitted, the
//! current scene (a [`SceneSnapshot`]) must still hold what the local edit wrote; when a
//! collaborator changed that key, parent or text range since, that operation is skipped, so undo
//! never reverts their edit (the same rule Loro's own manager follows). Redo is symmetric, and a
//! remote edit never clears the redo stack: only a new local edit does.
//!
//! Known limits (documented, tested): undoing a delete recreates the subtree under new node ids
//! (the history remaps its own later entries; ids held elsewhere go stale); text edits rebase
//! over one contiguous remote change in the same block and are skipped when it overlaps theirs;
//! mark runs on text deleted by an edit are not restored by undoing that edit (undoing a node
//! delete does restore them); an IME composition must be recorded as one edit after it commits;
//! typing is not coalesced by groups (only SetMeta and Move are), so record keystrokes batched;
//! a mark edit is skipped once anyone else typed in the same block (marks are tied to the text);
//! coalescing a gesture can skip a move whose old parent was deleted in the middle of it;
//! undoing a delete drops the protected meta keys (`legacy_id`) the server will not accept on create;
//! `cancel_undo`/`cancel_redo` are for a replay that was sent and failed, not after `Ok(None)`;
//! when characters repeat so a text change could sit in two places ("ab" to "abb"), the edit is
//! skipped rather than guessed.
//!
//! Content a collaborator adds is protected both ways: undoing a create, and redoing a delete,
//! are skipped when anyone added children or changed the text under the node since (deleting it
//! would take their work with it). Meta a collaborator changed on a node you are deleting goes
//! with the node.
//!
//! One replay may be in flight at a time: send the ops of [`UndoHistory::undo`] or
//! [`UndoHistory::redo`], then call [`UndoHistory::resolve`] (or a `cancel_*`) before asking again.
//! A replay is one batch, so it must fit [`MAX_OPS_PER_CALL`]: [`UndoHistory::capture`] refuses a
//! batch whose inverse would not (send it without recording), and an entry that grows past it
//! anyway is dropped with [`UndoError::TooLarge`] rather than wedging the stack.

use crate::scene::{SceneNodeKind, SceneOp, MAX_OPS_PER_CALL, PROTECTED_META, TEXT_MARKS};
use crate::style::{link_json, plain_value};
use serde_json::{Map, Value};
use std::collections::{HashMap, VecDeque};

pub const DEFAULT_MAX_DEPTH: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UndoError {
    #[error("node not found: {0}")]
    UnknownNode(String),
    #[error("text range out of bounds on {0}")]
    InvalidRange(String),
    #[error("node {0} has no text")]
    NotText(String),
    #[error("style not found: {0}")]
    UnknownStyle(String),
    #[error("create operation without a client id")]
    Malformed,
    #[error("{expected} nodes were created but the reply lists {got}")]
    CreatedMismatch { expected: usize, got: usize },
    #[error("undo or redo needs {0} operations (limit {MAX_OPS_PER_CALL})")]
    TooLarge(usize),
}

/// One live node as the caller reads it from the scene (a `scene_nodes` row).
#[derive(Debug, Clone, PartialEq)]
pub struct NodeState {
    pub kind: SceneNodeKind,
    pub parent: Option<String>,
    pub meta: Map<String, Value>,
    pub text: Option<String>,
}

/// A text range (unicode scalar offsets, `start < end`) carrying one mark value.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkRun {
    pub start: usize,
    pub end: usize,
    pub value: Value,
}

/// Read-only view of the current scene, implemented by each client over its own model.
pub trait SceneSnapshot {
    /// The live node `id`, or `None` when it is missing or deleted. A node of a kind with text
    /// (`SceneNodeKind::has_text`) must carry `Some` text, empty or not.
    fn node(&self, id: &str) -> Option<NodeState>;
    /// Ordered child ids of `parent` (`None`: the roots).
    fn children(&self, parent: Option<&str>) -> Vec<String>;
    /// Sorted, non-overlapping runs of mark `key` on `node`'s text.
    fn mark_runs(&self, node: &str, key: &str) -> Vec<MarkRun>;
    /// The value of the named style, or `None` when there is none.
    fn style(&self, _name: &str) -> Option<Value> {
        None
    }
}

/// A node the server reported creating (`Created` in the write reply), in operation order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedNode {
    pub client_id: Option<String>,
    pub node_id: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Expect {
    Meta {
        node: String,
        key: String,
        value: Option<Value>,
    },
    Parent {
        node: String,
        parent: Option<String>,
    },
    Alive {
        node: String,
        alive: bool,
    },
    ParentAlive(Option<String>),
    Text {
        node: String,
        text: String,
        pos: usize,
        len: usize,
    },
    Marks {
        node: String,
        key: String,
        start: usize,
        end: usize,
        runs: Vec<MarkRun>,
        text: String,
    },
    /// Each node still holds only the children (and text) this history knows of.
    Contained {
        nodes: Vec<(String, Vec<String>, Option<String>)>,
    },
    Style {
        name: String,
        value: Option<Value>,
    },
    /// Moving `node` under `parent` would not put it under itself.
    NotUnder {
        node: String,
        parent: Option<String>,
    },
}

/// Operations to replay plus what must hold before they run.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    ops: Vec<SceneOp>,
    expect: Vec<Expect>,
    /// `(client_id, node id)` for each node this item's create operations make: the id the node
    /// had before (kept current by [`UndoHistory::resolve`]).
    ids: Vec<(String, String)>,
    /// Shared by an item and its counterpart in the other direction: when one is skipped, the
    /// other is dropped too, so redo never re-applies what undo refused to revert (and back).
    pair: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Step {
    /// In replay order (the reverse of the forward operations).
    undo: Vec<Item>,
    redo: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Entry {
    steps: Vec<Step>,
}

/// A captured but not yet recorded batch (see [`UndoHistory::capture`]).
#[derive(Debug, Clone, PartialEq)]
#[must_use = "record the capture once the write succeeded"]
pub struct Pending {
    step: Step,
    /// Client ids of the batch's create operations, in order.
    creates: Vec<String>,
}

impl Pending {
    /// How many nodes the captured batch creates (the server reports them in order).
    pub fn create_count(&self) -> usize {
        self.creates.len()
    }
}

/// The operations to send for one undo or redo.
#[derive(Debug, Clone, PartialEq)]
#[must_use = "send the operations"]
pub struct Replay {
    /// Send as one batch of scene operations (at most `MAX_OPS_PER_CALL`).
    pub ops: Vec<SceneOp>,
    /// Inverse operations dropped because a collaborator changed what they would have reverted.
    pub skipped: usize,
    /// Older steps dropped before this one because every operation of them had been overwritten.
    pub dropped_steps: usize,
    renames: Vec<(String, String)>,
    dropped: Vec<u64>,
}

#[derive(Debug)]
pub struct UndoHistory {
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    open: Option<Entry>,
    group: usize,
    max_depth: usize,
    counter: u64,
}

impl Default for UndoHistory {
    fn default() -> Self {
        Self::new()
    }
}

// ───────────────────────── helpers ─────────────────────────

fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if x.is_f64() || y.is_f64() {
                x.as_f64() == y.as_f64()
            } else {
                x == y
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_json(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, a)| y.get(k).is_some_and(|b| same_json(a, b)))
        }
        _ => a == b,
    }
}

fn same_opt(a: &Option<Value>, b: &Option<Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => same_json(x, y),
        _ => false,
    }
}

fn norm(v: &Value) -> Option<Value> {
    (!v.is_null()).then(|| v.clone())
}

fn same_runs(a: &[MarkRun], b: &[MarkRun]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.start == y.start && x.end == y.end && same_json(&x.value, &y.value))
}

/// Runs clipped to `[start, end)`.
fn clip(runs: &[MarkRun], start: usize, end: usize) -> Vec<MarkRun> {
    runs.iter()
        .filter(|r| r.start < end && r.end > start)
        .map(|r| MarkRun {
            start: r.start.max(start),
            end: r.end.min(end),
            value: r.value.clone(),
        })
        .collect()
}

/// Operations that set `[start, end)` back to `runs` (the gaps are unmarked).
fn restore_marks(
    node: &str,
    key: &str,
    start: usize,
    end: usize,
    runs: &[MarkRun],
) -> Vec<SceneOp> {
    let mark = |s, e, value| SceneOp::Mark {
        node: node.to_owned(),
        start: s,
        end: e,
        key: key.to_owned(),
        value,
    };
    let mut out = Vec::new();
    let mut at = start;
    for r in runs {
        if r.start > at {
            out.push(mark(at, r.start, Value::Null));
        }
        out.push(mark(r.start, r.end, r.value.clone()));
        at = r.end;
    }
    if at < end {
        out.push(mark(at, end, Value::Null));
    }
    out
}

/// Where an edit at `[pos, pos + len)` of `expected` lands in `current`, when the two differ by
/// one contiguous change that does not touch that range. `None`: the change overlaps it, or (when
/// characters repeat, "ab" to "abb") the change could equally sit on either side of it.
fn rebase(expected: &str, current: &str, pos: usize, len: usize) -> Option<usize> {
    if expected == current {
        return Some(pos);
    }
    let (e, c): (Vec<char>, Vec<char>) = (expected.chars().collect(), current.chars().collect());
    let prefix = e.iter().zip(&c).take_while(|(a, b)| a == b).count();
    let suffix = e
        .iter()
        .rev()
        .zip(c.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let limit = e.len().min(c.len());
    // The changed span is [p, e.len() - s) in `expected`; with repeated characters it can slide,
    // so place it both leftmost (longest prefix first) and rightmost (longest suffix first).
    let place = |p: usize, s: usize| {
        let q = e.len() - s;
        let (before, after) = if len == 0 {
            (pos < p, pos > q)
        } else {
            (pos.saturating_add(len) <= p, pos >= q)
        };
        if before {
            Some(pos)
        } else if after {
            Some(pos.saturating_add(c.len()).saturating_sub(e.len()))
        } else {
            None
        }
    };
    let left = place(prefix, suffix.min(limit - prefix));
    let right = place(prefix.min(limit - suffix), suffix);
    left.filter(|l| right == Some(*l))
}

fn slice_chars(s: &str, pos: usize, len: usize) -> String {
    s.chars().skip(pos).take(len).collect()
}

fn splice_chars(s: &str, pos: usize, delete: usize, insert: &str) -> String {
    let mut out: String = s.chars().take(pos).collect();
    out.push_str(insert);
    out.extend(s.chars().skip(pos + delete));
    out
}

fn op_refs(op: &mut SceneOp) -> Vec<&mut String> {
    match op {
        SceneOp::Create { parent, .. } => parent.iter_mut().collect(),
        SceneOp::Move { node, parent, .. } => {
            std::iter::once(node).chain(parent.iter_mut()).collect()
        }
        SceneOp::Delete { node }
        | SceneOp::SetMeta { node, .. }
        | SceneOp::EditText { node, .. }
        | SceneOp::Mark { node, .. }
        | SceneOp::ApplyStyle { node, .. } => vec![node],
        SceneOp::SetStyle { .. } | SceneOp::RenameStyle { .. } | SceneOp::DeleteStyle { .. } => {
            Vec::new()
        }
    }
}

fn expect_refs(e: &mut Expect) -> Vec<&mut String> {
    match e {
        Expect::Style { .. } => Vec::new(),
        Expect::Parent { node, parent } => std::iter::once(node).chain(parent.iter_mut()).collect(),
        Expect::ParentAlive(p) => p.iter_mut().collect(),
        Expect::NotUnder { node, parent } => {
            std::iter::once(node).chain(parent.iter_mut()).collect()
        }
        Expect::Contained { nodes } => nodes
            .iter_mut()
            .flat_map(|(id, kids, _)| std::iter::once(id).chain(kids.iter_mut()))
            .collect(),
        Expect::Meta { node, .. }
        | Expect::Alive { node, .. }
        | Expect::Text { node, .. }
        | Expect::Marks { node, .. } => vec![node],
    }
}

/// Rewrites every node reference in `item` through `f`.
fn map_refs(item: &mut Item, f: &mut dyn FnMut(&mut String)) {
    item.ops.iter_mut().flat_map(op_refs).for_each(&mut *f);
    item.expect
        .iter_mut()
        .flat_map(expect_refs)
        .for_each(&mut *f);
    item.ids.iter_mut().for_each(|(_, id)| f(id));
}

fn subst(item: &mut Item, from: &str, to: &str) {
    map_refs(item, &mut |s| {
        if s == from {
            *s = to.to_owned();
        }
    });
}

// ───────────────────────── overlay ─────────────────────────

/// The snapshot plus the changes of the operations applied so far. Nodes created by the
/// operations being processed live under their `$client_id` reference.
#[derive(Clone)]
struct Overlay<'a> {
    base: &'a dyn SceneSnapshot,
    nodes: HashMap<String, Option<NodeState>>,
    kids: HashMap<Option<String>, Vec<String>>,
    runs: HashMap<(String, String), Vec<MarkRun>>,
    styles: HashMap<String, Option<Value>>,
}

impl<'a> Overlay<'a> {
    fn new(base: &'a dyn SceneSnapshot) -> Self {
        Self {
            base,
            nodes: HashMap::new(),
            kids: HashMap::new(),
            runs: HashMap::new(),
            styles: HashMap::new(),
        }
    }

    fn get(&mut self, id: &str) -> Option<&mut NodeState> {
        if !self.nodes.contains_key(id) {
            let n = if id.starts_with('$') {
                None
            } else {
                self.base.node(id)
            };
            self.nodes.insert(id.to_owned(), n);
        }
        self.nodes.get_mut(id).and_then(Option::as_mut)
    }

    fn need(&mut self, id: &str) -> Result<&mut NodeState, UndoError> {
        self.get(id)
            .ok_or_else(|| UndoError::UnknownNode(id.to_owned()))
    }

    fn style(&mut self, name: &str) -> Option<Value> {
        self.styles
            .entry(name.to_owned())
            .or_insert_with(|| self.base.style(name))
            .clone()
    }

    fn need_style(&mut self, name: &str) -> Result<Value, UndoError> {
        self.style(name)
            .ok_or_else(|| UndoError::UnknownStyle(name.to_owned()))
    }

    fn kids(&mut self, parent: &Option<String>) -> &mut Vec<String> {
        if !self.kids.contains_key(parent) {
            let v = match parent {
                Some(p) if p.starts_with('$') => Vec::new(),
                p => self.base.children(p.as_deref()),
            };
            self.kids.insert(parent.clone(), v);
        }
        self.kids.get_mut(parent).expect("just inserted")
    }

    fn runs(&mut self, node: &str, key: &str) -> &mut Vec<MarkRun> {
        let k = (node.to_owned(), key.to_owned());
        if !self.runs.contains_key(&k) {
            let v = if node.starts_with('$') {
                Vec::new()
            } else {
                self.base.mark_runs(node, key)
            };
            self.runs.insert(k.clone(), v);
        }
        self.runs.get_mut(&k).expect("just inserted")
    }

    /// Live descendants of `id` (itself first, then preorder) with each one's index under its parent.
    fn subtree(&mut self, id: &str) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        let mut stack = vec![(id.to_owned(), 0usize)];
        let mut first = true;
        while let Some((n, idx)) = stack.pop() {
            let Some(parent) = self.get(&n).map(|s| s.parent.clone()) else {
                continue;
            };
            let idx = if first {
                self.kids(&parent).iter().position(|k| *k == n).unwrap_or(0)
            } else {
                idx
            };
            first = false;
            let children = self.kids(&Some(n.clone())).clone();
            for (i, c) in children.into_iter().enumerate().rev() {
                stack.push((c, i));
            }
            out.push((n, idx));
        }
        out
    }

    fn apply(&mut self, op: &SceneOp) -> Result<(), UndoError> {
        match op {
            SceneOp::Create {
                kind,
                parent,
                index,
                client_id,
                meta,
                text,
            } => {
                let key = format!("${}", client_id.as_deref().ok_or(UndoError::Malformed)?);
                let kids = self.kids(parent);
                let at = index.map_or(kids.len(), |i| i.min(kids.len()));
                kids.insert(at, key.clone());
                self.nodes.insert(
                    key,
                    Some(NodeState {
                        kind: *kind,
                        parent: parent.clone(),
                        meta: meta.clone(),
                        text: kind.has_text().then(|| text.clone().unwrap_or_default()),
                    }),
                );
            }
            SceneOp::Move {
                node,
                parent,
                index,
            } => {
                let old = self.need(node)?.parent.clone();
                self.kids(&old).retain(|k| k != node);
                let kids = self.kids(parent);
                let at = index.map_or(kids.len(), |i| i.min(kids.len()));
                kids.insert(at, node.clone());
                self.need(node)?.parent = parent.clone();
            }
            SceneOp::Delete { node } => {
                let parent = self.need(node)?.parent.clone();
                for (n, _) in self.subtree(node) {
                    self.nodes.insert(n, None);
                }
                self.kids(&parent).retain(|k| k != node);
            }
            SceneOp::SetMeta { node, key, value } => {
                let meta = &mut self.need(node)?.meta;
                if value.is_null() {
                    meta.remove(key);
                } else {
                    meta.insert(key.clone(), value.clone());
                }
            }
            SceneOp::EditText {
                node,
                pos,
                delete,
                insert,
            } => {
                let text = self
                    .need(node)?
                    .text
                    .clone()
                    .ok_or_else(|| UndoError::NotText(node.clone()))?;
                if pos
                    .checked_add(*delete)
                    .is_none_or(|e| e > text.chars().count())
                {
                    return Err(UndoError::InvalidRange(node.clone()));
                }
                // Runs of every mark follow the edit. shortcut: no expand-at-boundary rule, so a run
                // ending at the edit point does not grow; only later Mark operations in the same
                // batch read these runs.
                let ins = insert.chars().count();
                let map = |p: usize| {
                    if p <= *pos {
                        p
                    } else if p >= pos + delete {
                        p - delete + ins
                    } else {
                        *pos
                    }
                };
                for key in TEXT_MARKS {
                    for r in self.runs(node, key).iter_mut() {
                        (r.start, r.end) = (map(r.start), map(r.end));
                    }
                    self.runs(node, key).retain(|r| r.start < r.end);
                }
                self.need(node)?.text = Some(splice_chars(&text, *pos, *delete, insert));
            }
            SceneOp::Mark {
                node,
                start,
                end,
                key,
                value,
            } => {
                let len = self
                    .need(node)?
                    .text
                    .as_ref()
                    .ok_or_else(|| UndoError::NotText(node.clone()))?
                    .chars()
                    .count();
                if start >= end || *end > len {
                    return Err(UndoError::InvalidRange(node.clone()));
                }
                let runs = self.runs(node, key);
                let mut out = Vec::new();
                for r in runs.drain(..) {
                    if r.end <= *start || r.start >= *end {
                        out.push(r);
                        continue;
                    }
                    if r.start < *start {
                        out.push(MarkRun {
                            end: *start,
                            ..r.clone()
                        });
                    }
                    if r.end > *end {
                        out.push(MarkRun { start: *end, ..r });
                    }
                }
                if !value.is_null() {
                    out.push(MarkRun {
                        start: *start,
                        end: *end,
                        value: value.clone(),
                    });
                }
                out.sort_by_key(|r| r.start);
                *runs = out;
            }
            // Linked layers follow a style in the snapshot; the overlay need not.
            SceneOp::SetStyle { name, value } => {
                self.styles.insert(name.clone(), Some(value.clone()));
            }
            SceneOp::RenameStyle { name, to } => {
                let value = self.need_style(name)?;
                self.styles.insert(name.clone(), None);
                self.styles.insert(to.clone(), Some(value));
            }
            SceneOp::DeleteStyle { name } => {
                self.styles.insert(name.clone(), None);
            }
            SceneOp::ApplyStyle { node, slot, name } => {
                let style = self.need_style(name)?;
                let plain = plain_value(*slot, &style)
                    .ok_or_else(|| UndoError::UnknownStyle(name.clone()))?;
                let meta = &mut self.need(node)?.meta;
                meta.insert(slot.plain_key().to_owned(), plain);
                meta.insert(slot.link_key().to_owned(), link_json(name, &style));
            }
        }
        Ok(())
    }

    /// Whether every expectation of `item` holds now; rebases a text edit over a remote change.
    fn admit(&mut self, item: &mut Item) -> bool {
        let mut rebased = None;
        for e in item.expect.clone() {
            let ok = match e {
                Expect::Meta { node, key, value } => self
                    .get(&node)
                    .is_some_and(|n| same_opt(&n.meta.get(&key).and_then(norm), &value)),
                Expect::Parent { node, parent } => {
                    self.get(&node).is_some_and(|n| n.parent == parent)
                }
                Expect::Alive { node, alive } => self.get(&node).is_some() == alive,
                Expect::ParentAlive(p) => p.is_none_or(|p| self.get(&p).is_some()),
                Expect::Text {
                    node,
                    text,
                    pos,
                    len,
                } => {
                    let cur = self.get(&node).and_then(|n| n.text.clone());
                    match cur.and_then(|c| rebase(&text, &c, pos, len)) {
                        Some(p) => {
                            rebased = Some(p);
                            true
                        }
                        None => false,
                    }
                }
                Expect::Marks {
                    node,
                    key,
                    start,
                    end,
                    runs,
                    text,
                } => {
                    let same_text = self
                        .get(&node)
                        .is_some_and(|n| n.text.as_deref() == Some(&text));
                    same_text && same_runs(&clip(self.runs(&node, &key), start, end), &runs)
                }
                Expect::Contained { nodes } => nodes.iter().all(|(id, allowed, text)| {
                    let kids = self.kids(&Some(id.clone())).clone();
                    self.get(id).is_some_and(|n| {
                        text.as_ref()
                            .is_none_or(|t| n.text.as_deref() == Some(t.as_str()))
                    }) && kids.iter().all(|k| allowed.contains(k))
                }),
                Expect::Style { name, value } => same_opt(&self.style(&name), &value),
                Expect::NotUnder { node, parent } => {
                    let mut cur = parent;
                    let mut hops = 0;
                    loop {
                        let Some(p) = cur else { break true };
                        hops += 1;
                        if p == node || hops > 100_000 {
                            break false;
                        }
                        cur = self.get(&p).and_then(|n| n.parent.clone());
                    }
                }
            };
            if !ok {
                return false;
            }
        }
        if let Some(p) = rebased {
            for op in &mut item.ops {
                if let SceneOp::EditText { pos, .. } = op {
                    *pos = p;
                }
            }
        }
        true
    }
}

// ───────────────────────── history ─────────────────────────

impl UndoHistory {
    pub fn new() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            open: None,
            group: 0,
            max_depth: DEFAULT_MAX_DEPTH,
            counter: 0,
        }
    }

    /// Keeps at most `n` undo steps (at least 1); older ones are evicted first.
    pub fn with_max_depth(mut self, n: usize) -> Self {
        self.max_depth = n.max(1);
        self
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.open.is_some()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len() + usize::from(self.open.is_some())
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open = None;
        self.group = 0;
    }

    /// Starts a gesture: every batch recorded until the matching [`end_group`] becomes one
    /// undo step (a 60 FPS drag, a resize, an ink move). Calls nest.
    pub fn begin_group(&mut self) {
        self.group += 1;
    }

    pub fn end_group(&mut self) {
        self.group = self.group.saturating_sub(1);
        if self.group == 0 {
            self.close_group();
        }
    }

    fn close_group(&mut self) {
        if let Some(mut e) = self.open.take() {
            coalesce(&mut e);
            self.push_entry(e);
        }
    }

    fn push_entry(&mut self, e: Entry) {
        if e.steps
            .iter()
            .all(|s| s.undo.is_empty() && s.redo.is_empty())
        {
            return;
        }
        self.undo.push_back(e);
        while self.undo.len() > self.max_depth {
            self.undo.pop_front();
        }
    }

    /// Captures the inverse of `ops` against the scene as it is `before` they are sent. Pass
    /// the result and the server's created nodes to [`record`] once the write succeeded.
    pub fn capture(
        &mut self,
        before: &dyn SceneSnapshot,
        ops: &[SceneOp],
    ) -> Result<Pending, UndoError> {
        let mut ov = Overlay::new(before);
        let mut step = Step::default();
        let mut creates = Vec::new();
        let mut renamed: HashMap<String, String> = HashMap::new();
        // What each created node held the moment it was created (later edits in the batch are
        // undone before its delete runs).
        let mut created_text: HashMap<String, Option<String>> = HashMap::new();
        for op in ops {
            let mut op = op.clone();
            // Fresh client ids, so steps replayed together never collide.
            if let SceneOp::Create { client_id, .. } = &mut op {
                self.counter += 1;
                let new = format!("u{}", self.counter);
                if let Some(old) = client_id.replace(new.clone()) {
                    renamed.insert(format!("${old}"), format!("${new}"));
                }
                creates.push(new);
            }
            for r in op_refs(&mut op) {
                if let Some(n) = renamed.get(r.as_str()) {
                    *r = n.clone();
                }
            }
            let (undo, redo) = self.invert(&mut ov, &op)?;
            ov.apply(&op)?;
            if let SceneOp::Create {
                client_id: Some(c), ..
            } = &op
            {
                let key = format!("${c}");
                let text = ov.get(&key).and_then(|n| n.text.clone());
                created_text.insert(key, text);
            }
            self.counter += 1;
            let pair = self.counter;
            step.undo.insert(0, Item { pair, ..undo });
            step.redo.push(Item { pair, ..redo });
        }
        // Undoing a create must not delete what anyone else put under the node: by the time its
        // delete runs, the children this batch made (deleted before it) and any it moved in
        // (moved back before it) are gone, so it has to be empty and hold its own text.
        for item in &mut step.undo {
            if let [SceneOp::Delete { node }] = item.ops.as_slice() {
                let text = created_text.get(node).cloned().flatten();
                item.expect.push(Expect::Contained {
                    nodes: vec![(node.clone(), Vec::new(), text)],
                });
            }
        }
        let size = |items: &[Item]| items.iter().map(|i| i.ops.len()).sum::<usize>();
        let (u, r) = (size(&step.undo), size(&step.redo));
        if u.max(r) > MAX_OPS_PER_CALL {
            return Err(UndoError::TooLarge(u.max(r)));
        }
        Ok(Pending { step, creates })
    }

    fn invert(&mut self, ov: &mut Overlay, op: &SceneOp) -> Result<(Item, Item), UndoError> {
        let item = |ops: Vec<SceneOp>, expect: Vec<Expect>| Item {
            ops,
            expect,
            ids: vec![],
            pair: 0,
        };
        Ok(match op {
            SceneOp::SetStyle { name, value } => {
                let old = ov.style(name);
                let is = |value| Expect::Style {
                    name: name.clone(),
                    value,
                };
                let inverse = match old.clone() {
                    Some(value) => SceneOp::SetStyle {
                        name: name.clone(),
                        value,
                    },
                    None => SceneOp::DeleteStyle { name: name.clone() },
                };
                (
                    item(vec![inverse], vec![is(Some(value.clone()))]),
                    item(vec![op.clone()], vec![is(old)]),
                )
            }
            SceneOp::RenameStyle { name, to } => {
                let value = ov.need_style(name)?;
                let is = |name: &String, value: Option<&Value>| Expect::Style {
                    name: name.clone(),
                    value: value.cloned(),
                };
                if name == to {
                    (item(vec![], vec![]), item(vec![], vec![]))
                } else {
                    (
                        item(
                            vec![SceneOp::RenameStyle {
                                name: to.clone(),
                                to: name.clone(),
                            }],
                            vec![is(to, Some(&value)), is(name, None)],
                        ),
                        item(vec![op.clone()], vec![is(name, Some(&value)), is(to, None)]),
                    )
                }
            }
            SceneOp::DeleteStyle { name } => {
                let old = ov.need_style(name)?;
                let is = |value| Expect::Style {
                    name: name.clone(),
                    value,
                };
                (
                    item(
                        vec![SceneOp::SetStyle {
                            name: name.clone(),
                            value: old.clone(),
                        }],
                        vec![is(None)],
                    ),
                    item(vec![op.clone()], vec![is(Some(old))]),
                )
            }
            SceneOp::ApplyStyle { node, slot, name } => {
                let style = ov.need_style(name)?;
                let plain = plain_value(*slot, &style)
                    .ok_or_else(|| UndoError::UnknownStyle(name.clone()))?;
                let meta = &ov.need(node)?.meta;
                let keys = [
                    (slot.plain_key(), plain),
                    (slot.link_key(), link_json(name, &style)),
                ];
                let (mut back, mut was, mut now) = (Vec::new(), Vec::new(), Vec::new());
                for (key, new) in keys {
                    let old = meta.get(key).and_then(norm);
                    let expect = |value| Expect::Meta {
                        node: node.clone(),
                        key: key.to_owned(),
                        value,
                    };
                    back.push(SceneOp::SetMeta {
                        node: node.clone(),
                        key: key.to_owned(),
                        value: old.clone().unwrap_or(Value::Null),
                    });
                    now.push(expect(Some(new)));
                    was.push(expect(old));
                }
                (item(back, now), item(vec![op.clone()], was))
            }
            SceneOp::Create {
                parent, client_id, ..
            } => {
                let cid = client_id.clone().ok_or(UndoError::Malformed)?;
                let key = format!("${cid}");
                (
                    item(
                        vec![SceneOp::Delete { node: key.clone() }],
                        vec![Expect::Alive {
                            node: key,
                            alive: true,
                        }],
                    ),
                    Item {
                        ops: vec![op.clone()],
                        expect: vec![Expect::ParentAlive(parent.clone())],
                        ids: vec![(cid, String::new())],
                        pair: 0,
                    },
                )
            }
            SceneOp::Move {
                node,
                parent,
                index,
            } => {
                let old = ov.need(node)?.parent.clone();
                let old_index = ov.kids(&old).iter().position(|k| k == node);
                (
                    item(
                        vec![SceneOp::Move {
                            node: node.clone(),
                            parent: old.clone(),
                            index: old_index,
                        }],
                        vec![
                            Expect::Parent {
                                node: node.clone(),
                                parent: parent.clone(),
                            },
                            Expect::ParentAlive(old.clone()),
                            Expect::NotUnder {
                                node: node.clone(),
                                parent: old.clone(),
                            },
                        ],
                    ),
                    item(
                        vec![SceneOp::Move {
                            node: node.clone(),
                            parent: parent.clone(),
                            index: *index,
                        }],
                        vec![
                            Expect::Parent {
                                node: node.clone(),
                                parent: old,
                            },
                            Expect::ParentAlive(parent.clone()),
                            Expect::NotUnder {
                                node: node.clone(),
                                parent: parent.clone(),
                            },
                        ],
                    ),
                )
            }
            SceneOp::Delete { node } => {
                let parent = ov.need(node)?.parent.clone();
                let mut ops = Vec::new();
                let mut ids = Vec::new();
                let mut cid_of: HashMap<String, String> = HashMap::new();
                let mut contained = Vec::new();
                for (n, idx) in ov.subtree(node) {
                    self.counter += 1;
                    let cid = format!("u{}", self.counter);
                    let st = ov.need(&n)?.clone();
                    contained.push((
                        n.clone(),
                        ov.kids(&Some(n.clone())).clone(),
                        st.text.clone(),
                    ));
                    let is_root = n == *node;
                    let mut meta = st.meta.clone();
                    meta.retain(|k, _| !PROTECTED_META.contains(&k.as_str()));
                    ops.push(SceneOp::Create {
                        kind: st.kind,
                        parent: if is_root {
                            parent.clone()
                        } else {
                            st.parent
                                .as_ref()
                                .and_then(|p| cid_of.get(p))
                                .map(|c| format!("${c}"))
                        },
                        index: is_root.then_some(idx),
                        client_id: Some(cid.clone()),
                        meta,
                        text: st.text.clone().filter(|t| !t.is_empty()),
                    });
                    if st.text.is_some() {
                        for key in TEXT_MARKS {
                            let len = st.text.as_deref().map_or(0, |t| t.chars().count());
                            let runs = ov.runs(&n, key).clone();
                            ops.extend(
                                restore_marks(&format!("${cid}"), key, 0, len, &runs)
                                    .into_iter()
                                    .filter(|o| {
                                        !matches!(
                                            o,
                                            SceneOp::Mark {
                                                value: Value::Null,
                                                ..
                                            }
                                        )
                                    }),
                            );
                        }
                    }
                    cid_of.insert(n.clone(), cid.clone());
                    ids.push((cid, n));
                }
                (
                    Item {
                        ops,
                        expect: vec![
                            Expect::Alive {
                                node: node.clone(),
                                alive: false,
                            },
                            Expect::ParentAlive(parent),
                        ],
                        ids,
                        pair: 0,
                    },
                    item(
                        vec![op.clone()],
                        vec![
                            Expect::Alive {
                                node: node.clone(),
                                alive: true,
                            },
                            Expect::Contained { nodes: contained },
                        ],
                    ),
                )
            }
            SceneOp::SetMeta { node, key, value } => {
                let old = ov.need(node)?.meta.get(key).and_then(norm);
                let (meta, new) = (
                    |k: &str, v: Option<Value>| Expect::Meta {
                        node: node.clone(),
                        key: k.to_owned(),
                        value: v,
                    },
                    norm(value),
                );
                (
                    item(
                        vec![SceneOp::SetMeta {
                            node: node.clone(),
                            key: key.clone(),
                            value: old.clone().unwrap_or(Value::Null),
                        }],
                        vec![meta(key, new)],
                    ),
                    item(vec![op.clone()], vec![meta(key, old)]),
                )
            }
            SceneOp::EditText {
                node,
                pos,
                delete,
                insert,
            } => {
                let text = ov
                    .need(node)?
                    .text
                    .clone()
                    .ok_or_else(|| UndoError::NotText(node.clone()))?;
                if pos
                    .checked_add(*delete)
                    .is_none_or(|e| e > text.chars().count())
                {
                    return Err(UndoError::InvalidRange(node.clone()));
                }
                let removed = slice_chars(&text, *pos, *delete);
                let ins = insert.chars().count();
                let after = splice_chars(&text, *pos, *delete, insert);
                (
                    item(
                        vec![SceneOp::EditText {
                            node: node.clone(),
                            pos: *pos,
                            delete: ins,
                            insert: removed,
                        }],
                        vec![Expect::Text {
                            node: node.clone(),
                            text: after,
                            pos: *pos,
                            len: ins,
                        }],
                    ),
                    item(
                        vec![op.clone()],
                        vec![Expect::Text {
                            node: node.clone(),
                            text,
                            pos: *pos,
                            len: *delete,
                        }],
                    ),
                )
            }
            SceneOp::Mark {
                node,
                start,
                end,
                key,
                ..
            } => {
                let text = ov
                    .need(node)?
                    .text
                    .clone()
                    .ok_or_else(|| UndoError::NotText(node.clone()))?;
                if start >= end || *end > text.chars().count() {
                    return Err(UndoError::InvalidRange(node.clone()));
                }
                let old = clip(ov.runs(node, key), *start, *end);
                // The runs after the operation, read off a scratch copy of the overlay state.
                let mut probe = Overlay::new(ov.base);
                probe
                    .nodes
                    .insert(node.clone(), ov.nodes.get(node.as_str()).cloned().flatten());
                probe
                    .runs
                    .insert((node.clone(), key.clone()), ov.runs(node, key).clone());
                probe.apply(op)?;
                let new = clip(probe.runs(node, key), *start, *end);
                let marks = |runs: Vec<MarkRun>| Expect::Marks {
                    node: node.clone(),
                    key: key.clone(),
                    start: *start,
                    end: *end,
                    runs,
                    text: text.clone(),
                };
                (
                    item(
                        restore_marks(node, key, *start, *end, &old),
                        vec![marks(new)],
                    ),
                    item(vec![op.clone()], vec![marks(old)]),
                )
            }
        })
    }

    /// Records a captured batch after the server accepted it. `created` lists the nodes it created, in
    /// operation order. Clears the redo stack; joins the open group when there is one.
    pub fn record(&mut self, pending: Pending, created: &[CreatedNode]) -> Result<(), UndoError> {
        // The write succeeded, so whatever was undone is stale even if this record fails (an
        // empty batch changed nothing, so it leaves redo alone).
        if !(pending.step.undo.is_empty() && pending.step.redo.is_empty()) {
            self.redo.clear();
        }
        if created.len() != pending.creates.len() {
            return Err(UndoError::CreatedMismatch {
                expected: pending.creates.len(),
                got: created.len(),
            });
        }
        let mut step = pending.step;
        for (cid, node) in pending.creates.iter().zip(created) {
            let key = format!("${cid}");
            step.undo
                .iter_mut()
                .for_each(|i| subst(i, &key, &node.node_id));
            for i in &mut step.redo {
                for (c, id) in &mut i.ids {
                    if c == cid {
                        id.clone_from(&node.node_id);
                    }
                }
            }
        }
        if step.undo.is_empty() && step.redo.is_empty() {
            return Ok(());
        }
        if self.group > 0 {
            self.open
                .get_or_insert_with(Entry::default)
                .steps
                .push(step);
        } else {
            self.push_entry(Entry { steps: vec![step] });
        }
        Ok(())
    }

    /// The operations undoing the newest step, or `None` with nothing to undo. Steps a collaborator
    /// has already overwritten are dropped. Send `ops` as one batch, then call [`resolve`] with
    /// the reply's created nodes (or [`cancel`] if the write failed).
    pub fn undo(&mut self, now: &dyn SceneSnapshot) -> Result<Option<Replay>, UndoError> {
        self.replay(now, true)
    }

    pub fn redo(&mut self, now: &dyn SceneSnapshot) -> Result<Option<Replay>, UndoError> {
        self.replay(now, false)
    }

    fn replay(
        &mut self,
        now: &dyn SceneSnapshot,
        undoing: bool,
    ) -> Result<Option<Replay>, UndoError> {
        self.close_group();
        let mut dropped_steps = 0;
        loop {
            let Some(entry) = (if undoing {
                self.undo.pop_back()
            } else {
                self.redo.pop()
            }) else {
                return Ok(None);
            };
            let mut entry = entry;
            let mut replay = play(&entry, now, undoing);
            if replay.ops.is_empty() {
                dropped_steps += 1;
                continue;
            }
            replay.dropped_steps = dropped_steps;
            drop_pairs(&mut entry, &replay.dropped);
            if replay.ops.len() > MAX_OPS_PER_CALL {
                return Err(UndoError::TooLarge(replay.ops.len()));
            }
            if undoing {
                self.redo.push(entry);
            } else {
                self.push_entry(entry);
            }
            return Ok(Some(replay));
        }
    }

    /// Feeds back the nodes a replay's create operations made (recreated nodes get new ids), so
    /// the remaining history keeps pointing at them.
    pub fn resolve(&mut self, replay: &Replay, created: &[CreatedNode]) {
        for c in created {
            let Some(cid) = &c.client_id else { continue };
            if let Some((_, old)) = replay.renames.iter().find(|(k, _)| k == cid) {
                if *old != c.node_id {
                    let (old, new) = (old.clone(), c.node_id.clone());
                    self.remap(&old, &new);
                }
            }
        }
    }

    fn remap(&mut self, from: &str, to: &str) {
        let entries = self
            .undo
            .iter_mut()
            .chain(self.redo.iter_mut())
            .chain(self.open.iter_mut());
        for step in entries.flat_map(|e| e.steps.iter_mut()) {
            for item in step.undo.iter_mut().chain(step.redo.iter_mut()) {
                subst(item, from, to);
            }
        }
    }

    /// Puts the step of an undo whose write failed back where it was. Call it before recording
    /// anything else (a record would make the moved step stale). No-op once another edit
    /// has been recorded since.
    pub fn cancel_undo(&mut self) {
        if let Some(e) = self.redo.pop() {
            self.undo.push_back(e);
        }
    }

    /// Like [`Self::cancel_undo`] for a failed redo.
    pub fn cancel_redo(&mut self) {
        if let Some(e) = self.undo.pop_back() {
            self.redo.push(e);
        }
    }
}

/// Removes the items of the given pairs from both directions.
fn drop_pairs(entry: &mut Entry, pairs: &[u64]) {
    if pairs.is_empty() {
        return;
    }
    for s in &mut entry.steps {
        s.undo.retain(|i| !pairs.contains(&i.pair));
        s.redo.retain(|i| !pairs.contains(&i.pair));
    }
    entry
        .steps
        .retain(|s| !(s.undo.is_empty() && s.redo.is_empty()));
}

/// Runs an entry's items against `now`, keeping those whose expectations still hold.
fn play(entry: &Entry, now: &dyn SceneSnapshot, undoing: bool) -> Replay {
    let mut ov = Overlay::new(now);
    let mut alias: Vec<(String, String)> = Vec::new();
    let mut out = Replay {
        ops: Vec::new(),
        skipped: 0,
        dropped_steps: 0,
        renames: Vec::new(),
        dropped: Vec::new(),
    };
    let steps: Vec<&Step> = if undoing {
        entry.steps.iter().rev().collect()
    } else {
        entry.steps.iter().collect()
    };
    for step in steps {
        for item in if undoing { &step.undo } else { &step.redo } {
            let mut it = item.clone();
            // Nodes recreated earlier in this batch are reached through their client id.
            for (from, to) in &alias {
                subst(&mut it, from, to);
            }
            let mut trial = ov.clone();
            if !trial.admit(&mut it) || !it.ops.iter().all(|op| trial.apply(op).is_ok()) {
                out.skipped += 1;
                out.dropped.push(item.pair);
                continue;
            }
            ov = trial;
            for (cid, old) in &it.ids {
                alias.push((old.clone(), format!("${cid}")));
                out.renames.push((cid.clone(), old.clone()));
            }
            out.ops.extend(it.ops);
        }
    }
    out
}

/// Merges the repeated SetMeta and Move items of a gesture: per node and key (or node, for
/// moves) one undo item survives, at the position of the newest, restoring the oldest state (so
/// it still runs before the undo of anything created in between), and one redo item at the
/// position of the newest, setting the newest state. A 60 FPS drag undoes in a handful of
/// operations. Other items stay where they are.
fn coalesce(e: &mut Entry) {
    type Key = (String, Option<String>);
    // A node a batch created is "$cid" in its redo items and the real id in its undo items.
    let alias: HashMap<String, String> = e
        .steps
        .iter()
        .flat_map(|s| &s.redo)
        .flat_map(|i| &i.ids)
        .filter(|(_, id)| !id.is_empty())
        .map(|(cid, id)| (format!("${cid}"), id.clone()))
        .collect();
    let raw_key = |i: &Item| -> Option<Key> {
        let real = |n: &String| alias.get(n).unwrap_or(n).clone();
        match (i.ops.as_slice(), i.expect.first()) {
            ([SceneOp::SetMeta { .. }], Some(Expect::Meta { node, key, .. })) => {
                Some((real(node), Some(key.clone())))
            }
            ([SceneOp::Move { .. }], Some(Expect::Parent { node, .. })) => Some((real(node), None)),
            _ => None,
        }
    };
    let mut newest_undo: HashMap<Key, (usize, usize)> = HashMap::new();
    let mut newest_redo: HashMap<Key, (usize, usize, u64)> = HashMap::new();
    for (si, s) in e.steps.iter().enumerate() {
        for (ii, i) in s.undo.iter().enumerate().rev() {
            if let Some(k) = raw_key(i) {
                newest_undo.insert(k, (si, ii));
            }
        }
        for (ii, i) in s.redo.iter().enumerate() {
            if let Some(k) = raw_key(i) {
                newest_redo.insert(k, (si, ii, i.pair));
            }
        }
    }
    // Only keys with both directions are merged; anything else stays as recorded.
    let key_of = |i: &Item| {
        raw_key(i).filter(|k| newest_undo.contains_key(k) && newest_redo.contains_key(k))
    };
    let mut oldest_undo: HashMap<Key, Item> = HashMap::new();
    let mut oldest_pre: HashMap<Key, Expect> = HashMap::new();
    for s in &e.steps {
        // Undo items run newest first inside a step, so walk them backwards for time order.
        for i in s.undo.iter().rev() {
            if let Some(k) = key_of(i) {
                oldest_undo.entry(k).or_insert_with(|| i.clone());
            }
        }
        for i in &s.redo {
            if let Some(k) = key_of(i) {
                oldest_pre.entry(k).or_insert_with(|| i.expect[0].clone());
            }
        }
    }
    for (si, s) in e.steps.iter_mut().enumerate() {
        let mut at = 0;
        s.undo.retain_mut(|i| {
            let here = at;
            at += 1;
            let Some(k) = key_of(i) else { return true };
            if newest_undo[&k] != (si, here) {
                return false;
            }
            let post = i.expect[0].clone();
            *i = oldest_undo[&k].clone();
            i.expect[0] = post;
            i.pair = newest_redo[&k].2;
            true
        });
        at = 0;
        s.redo.retain_mut(|i| {
            let here = at;
            at += 1;
            let Some(k) = key_of(i) else { return true };
            let (rs, ri, _) = newest_redo[&k];
            if (rs, ri) != (si, here) {
                return false;
            }
            i.expect[0] = oldest_pre[&k].clone();
            true
        });
    }
    e.steps
        .retain(|s| !(s.undo.is_empty() && s.redo.is_empty()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rebase_shifts_over_a_change_before_and_refuses_one_that_overlaps() {
        // remote change at the front: "hello big world" -> "HELLO! big world"
        assert_eq!(rebase("hello big world", "HELLO! big world", 6, 4), Some(7));
        // remote change at the end does not move an earlier range
        assert_eq!(
            rebase("hello big world", "hello big world!!", 6, 4),
            Some(6)
        );
        // remote change inside the range
        assert_eq!(rebase("hello big world", "hello BIG world", 6, 4), None);
        // a pure insertion at the very point of a zero-length range is ambiguous
        assert_eq!(rebase("ab", "aXb", 1, 0), None);
        assert_eq!(rebase("ab", "aXb", 0, 0), Some(0));
        assert_eq!(rebase("ab", "aXb", 2, 0), Some(3));
        assert_eq!(rebase("same", "same", 2, 1), Some(2));
        // repeated characters: the change could be either "b", so the edit is not guessed
        assert_eq!(rebase("abb", "ab", 1, 1), None);
        assert_eq!(rebase("abb", "ab", 0, 1), Some(0));
    }

    #[test]
    fn numbers_compare_by_value() {
        assert!(same_json(&json!(1), &json!(1.0)));
        assert!(!same_json(&json!(1), &json!(2)));
        assert!(same_opt(&None, &None));
        assert!(!same_opt(&None, &Some(json!(0))));
    }

    #[test]
    fn clip_and_restore_cover_gaps_with_unmarks() {
        let runs = vec![MarkRun {
            start: 2,
            end: 4,
            value: json!(true),
        }];
        assert_eq!(
            clip(&runs, 3, 8),
            [MarkRun {
                start: 3,
                end: 4,
                value: json!(true)
            }]
        );
        let ops = restore_marks("n", "bold", 0, 6, &runs);
        let spans: Vec<(usize, usize, bool)> = ops
            .iter()
            .map(|o| match o {
                SceneOp::Mark {
                    start, end, value, ..
                } => (*start, *end, value.is_null()),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(spans, [(0, 2, true), (2, 4, false), (4, 6, true)]);
    }
}
