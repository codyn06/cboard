//! Auto layout on the canvas (#412). The server lays stacks out too; the app adds the same values
//! to its own writes, so the view follows at once and one undo takes everything back.

use super::{aabb_union, meta_num, placement, round_clean, DesignScene, Layer};
use cboard_canvas::design::to_local;
use cboard_canvas::{Aabb, Point};
use cboard_core::component::is_virtual;
use cboard_core::layout::{self, Axis, Node, SizeMode};
use cboard_core::scene::{SceneNodeKind, SceneOp, MAX_OPS_PER_CALL};
use cboard_core::undo::CreatedNode;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// The gap of a new stack whose layers give none.
const DEFAULT_GAP: f64 = 8.0;

/// Where a drag lands in or out of a stack.
#[derive(Debug, Clone)]
pub struct StackDrop {
    pub ops: Vec<SceneOp>,
    /// The insertion line, when the drop goes into a stack.
    pub line: Option<Aabb>,
}

fn axis_of(layer: &Layer) -> Option<Axis> {
    layout::stack_axis(layer.kind, &layer.node.meta)
}

fn takes_part(layer: &Layer) -> bool {
    layout::takes_part(layer.kind, &layer.node.meta)
}

fn start(b: &Aabb, axis: Axis) -> f64 {
    match axis {
        Axis::Row => b.min.x,
        Axis::Column => b.min.y,
    }
}

fn end(b: &Aabb, axis: Axis) -> f64 {
    match axis {
        Axis::Row => b.max.x,
        Axis::Column => b.max.y,
    }
}

fn middle(b: &Aabb, axis: Axis) -> f64 {
    (start(b, axis) + end(b, axis)) / 2.0
}

fn set(node: &str, key: &str, value: Value) -> SceneOp {
    SceneOp::SetMeta {
        node: node.to_owned(),
        key: key.to_owned(),
        value,
    }
}

fn move_to(node: &str, parent: &str, index: Option<usize>) -> SceneOp {
    SceneOp::Move {
        node: node.to_owned(),
        parent: Some(parent.to_owned()),
        index,
    }
}

/// The middle one of the spaces between `boxes`, which are in order along `axis`.
fn usual_gap(boxes: &[Aabb], axis: Axis) -> f64 {
    let mut gaps: Vec<f64> = boxes
        .windows(2)
        .map(|p| (start(&p[1], axis) - end(&p[0], axis)).max(0.0))
        .collect();
    gaps.sort_by(f64::total_cmp);
    gaps.get(gaps.len() / 2)
        .map_or(DEFAULT_GAP, |g| round_clean(*g))
}

impl DesignScene {
    pub fn is_stack(&self, id: &str) -> bool {
        self.get(id).is_some_and(|l| axis_of(l).is_some())
    }

    /// Whether a stack places `id`.
    pub fn in_stack(&self, id: &str) -> bool {
        self.get(id)
            .is_some_and(|l| takes_part(l) && self.is_stack(l.parent()))
    }

    fn child_ids(&self, id: &str) -> Vec<String> {
        self.children
            .get(id)
            .into_iter()
            .flatten()
            .map(|&i| self.layers[i].node.id.clone())
            .collect()
    }

    /// The stack around `id`, itself included, that no other stack is around.
    fn top_stack(&self, id: &str) -> Option<String> {
        std::iter::once(id.to_owned())
            .chain(self.ancestors(id))
            .rfind(|a| self.is_stack(a))
    }

    /// `ops` plus what the stacks they touch then store, in the same write.
    pub fn with_layout(&self, mut ops: Vec<SceneOp>) -> Vec<SceneOp> {
        let turns_on = ops.iter().any(
            |op| matches!(op, SceneOp::SetMeta { key, value, .. } if key == layout::LAYOUT && !value.is_null()),
        );
        // Children that are not loaded would be taken for none.
        if self.truncated || !(turns_on || self.layers.iter().any(|l| axis_of(l).is_some())) {
            return ops;
        }
        // A size set by hand stays: the side it is on stops fitting or filling.
        let fixed: Vec<SceneOp> = ops
            .iter()
            .filter_map(|op| {
                let SceneOp::SetMeta { node, key, value } = op else {
                    return None;
                };
                let mode = match key.as_str() {
                    "w" => layout::WIDTH_MODE,
                    "h" => layout::HEIGHT_MODE,
                    _ => return None,
                };
                let layer = self.get(node)?;
                let sized = self.in_stack(node) || self.is_stack(node);
                (sized
                    && layout::size_mode(&layer.node.meta, mode) != SizeMode::Fixed
                    && meta_num(&layer.node.meta, key) != value.as_f64())
                .then(|| set(node, mode, Value::Null))
            })
            .collect();
        ops.extend(fixed);

        let created: Vec<CreatedNode> = ops
            .iter()
            .filter_map(|op| match op {
                SceneOp::Create {
                    client_id: Some(c), ..
                } => Some(CreatedNode {
                    client_id: Some(c.clone()),
                    node_id: format!("${c}"),
                }),
                _ => None,
            })
            .collect();
        let after = self.apply_ops(&ops, &created);
        let mut touched: Vec<String> = Vec::new();
        // Text styles and main components show in many places.
        let mut anywhere = false;
        for op in &ops {
            match op {
                SceneOp::Create { client_id, .. } => {
                    touched.extend(client_id.as_ref().map(|c| format!("${c}")));
                }
                SceneOp::Move { node, .. } | SceneOp::Delete { node } => {
                    touched.push(node.clone());
                    touched.extend(self.get(node).map(|l| l.parent().to_owned()));
                }
                SceneOp::SetMeta { node, .. }
                | SceneOp::EditText { node, .. }
                | SceneOp::ApplyStyle { node, .. } => touched.push(node.clone()),
                SceneOp::SetStyle { value, .. } => anywhere |= value.is_object(),
                SceneOp::Mark { .. }
                | SceneOp::RenameStyle { .. }
                | SceneOp::DeleteStyle { .. } => {}
            }
        }
        let is_main = |id: &String| {
            after
                .get(id)
                .is_some_and(|l| l.kind == Some(SceneNodeKind::ComponentMaster))
        };
        anywhere |= touched
            .iter()
            .any(|id| is_main(id) || after.ancestors(id).iter().any(is_main));
        if anywhere {
            touched.extend(after.layers.iter().map(|l| l.node.id.clone()));
        }
        let tops: HashSet<String> = touched
            .iter()
            .filter(|id| !is_virtual(id))
            .filter_map(|id| after.top_stack(id))
            .collect();
        if tops.is_empty() {
            return ops;
        }
        // The layers inside a copy are laid out with it.
        let own: Vec<&Layer> = after
            .layers
            .iter()
            .filter(|l| !is_virtual(&l.node.id))
            .collect();
        let at: HashMap<&str, usize> = own
            .iter()
            .enumerate()
            .map(|(i, l)| (l.node.id.as_str(), i))
            .collect();
        let nodes: Vec<Node> = own
            .iter()
            .map(|l| Node {
                kind: l.kind,
                parent: at.get(l.parent()).copied(),
                meta: &l.node.meta,
                text: &l.node.text,
                size: l
                    .copy
                    .as_ref()
                    .and(l.local)
                    .map(|b| (b.width(), b.height())),
            })
            .collect();

        let mut derived = ops.clone();
        let mut restored: Vec<usize> = Vec::new();
        for target in layout::changes(&nodes) {
            let id = own[target.node].node.id.as_str();
            if !after.top_stack(id).is_some_and(|top| tops.contains(&top)) {
                continue;
            }
            let value = json!(target.value);
            if let Some(cid) = id.strip_prefix('$') {
                for op in &mut derived {
                    if let SceneOp::Create {
                        client_id: Some(c),
                        meta,
                        ..
                    } = op
                    {
                        if c == cid {
                            meta.insert(target.key.to_owned(), value.clone());
                        }
                    }
                }
                continue;
            }
            let written = derived.iter().rposition(|op| {
                matches!(op, SceneOp::SetMeta { node, key, .. } if node == id && key == target.key)
            });
            match written {
                Some(i) => {
                    derived[i] = set(id, target.key, value);
                    let stored = self
                        .get(id)
                        .and_then(|l| meta_num(&l.node.meta, target.key));
                    if stored == Some(target.value) {
                        restored.push(i);
                    }
                }
                None => derived.push(set(id, target.key, value)),
            }
        }
        // A value the layout puts back is no change.
        restored.sort_unstable();
        for i in restored.into_iter().rev() {
            derived.remove(i);
        }
        // Past the limit the server still lays out. Only turning a stack on needs the old places
        // here, for undo, so that write is refused instead.
        if derived.len() > MAX_OPS_PER_CALL && !turns_on {
            return ops;
        }
        derived
    }

    /// The moves that put `ids`, in that order, before the sibling `anchor` of `parent`, or last.
    fn moves_before(&self, parent: &str, ids: &[String], anchor: Option<&str>) -> Vec<SceneOp> {
        let mut order = self.child_ids(parent);
        let mut ops = Vec::new();
        for id in ids {
            let before = order.iter().position(|c| c == id);
            if let Some(i) = before {
                order.remove(i);
            }
            let at = anchor
                .and_then(|a| order.iter().position(|c| c == a))
                .unwrap_or(order.len());
            order.insert(at, id.clone());
            if before != Some(at) {
                ops.push(move_to(id, parent, Some(at)));
            }
        }
        ops
    }

    /// The children a stack places, leaving out `except`.
    fn flow(&self, stack: &str, except: &HashSet<String>) -> Vec<&Layer> {
        self.children
            .get(stack)
            .into_iter()
            .flatten()
            .map(|&i| &self.layers[i])
            .filter(|l| takes_part(l) && !except.contains(&l.node.id))
            .collect()
    }

    fn line_at(&self, stack: &Layer, flow: &[&Layer], k: usize) -> Option<Aabb> {
        let (axis, frame) = (axis_of(stack)?, stack.world?);
        let gap = meta_num(&stack.node.meta, layout::GAP)
            .unwrap_or(0.0)
            .max(0.0);
        let [top, right, bottom, left] = layout::padding(&stack.node.meta).map(|v| v as f64);
        let along = match (flow.get(k).and_then(|l| l.world), flow.last()) {
            (Some(next), _) => start(&next, axis) - gap / 2.0,
            (None, Some(last)) => end(&last.world?, axis) + gap / 2.0,
            (None, None) => match axis {
                Axis::Row => frame.min.x + left,
                Axis::Column => frame.min.y + top,
            },
        };
        Some(match axis {
            Axis::Row => Aabb::from_corners(
                Point::new(along, frame.min.y + top),
                Point::new(along, frame.max.y - bottom),
            ),
            Axis::Column => Aabb::from_corners(
                Point::new(frame.min.x + left, along),
                Point::new(frame.max.x - right, along),
            ),
        })
    }

    /// The first child whose middle is past `at`.
    fn place_in(flow: &[&Layer], axis: Axis, at: Point) -> usize {
        let pointer = match axis {
            Axis::Row => at.x,
            Axis::Column => at.y,
        };
        flow.iter()
            .position(|l| l.world.is_some_and(|w| middle(&w, axis) > pointer))
            .unwrap_or(flow.len())
    }

    /// What dropping `ids`, dragged by `(dx, dy)` with the pointer at `at`, means when a stack is
    /// involved. `None` is an ordinary move.
    pub fn stack_drop(&self, ids: &[String], at: Point, dx: f64, dy: f64) -> Option<StackDrop> {
        let mut roots = self.effective_roots(ids);
        roots.sort_by_key(|id| self.layer_index(id));
        let layers: Vec<&Layer> = roots.iter().filter_map(|id| self.get(id)).collect();
        if self.truncated || layers.is_empty() || !layers.iter().all(|l| takes_part(l)) {
            return None;
        }
        let moving: HashSet<String> = roots
            .iter()
            .flat_map(|id| std::iter::once(id.clone()).chain(self.descendants(id)))
            .collect();
        let under = self
            .index
            .visible(&Aabb::from_corners(at, at))
            .into_iter()
            .rev()
            .filter(|i| i.bounds.contains(at) && !moving.contains(&i.id) && !is_virtual(&i.id))
            .filter(|i| {
                matches!(
                    i.kind,
                    Some(SceneNodeKind::Frame | SceneNodeKind::ComponentMaster)
                )
            })
            .find(|i| self.get(&i.id).is_some_and(|l| !l.locked))
            .map(|i| i.id.clone());
        let stack = under.as_ref().and_then(|id| {
            std::iter::once(id.clone())
                .chain(self.ancestors(id))
                .find(|a| self.is_stack(a))
                .filter(|s| self.get(s).is_some_and(|l| !l.locked))
        });
        let into_stack = stack.is_some();
        if !into_stack && !roots.iter().any(|id| self.in_stack(id)) {
            return None;
        }
        let target = stack.or(under).unwrap_or_else(|| self.root.clone());
        let kind = if target == self.root {
            Some(SceneNodeKind::SpatialCanvas)
        } else {
            self.get(&target).and_then(|l| l.kind)
        };
        if !layers
            .iter()
            .all(|l| l.kind.is_some_and(|k| k.allowed_under(kind)))
        {
            return None;
        }
        if into_stack {
            let holder = self.get(&target)?;
            let flow = self.flow(&target, &moving);
            let k = Self::place_in(&flow, axis_of(holder)?, at);
            let anchor = flow.get(k).map(|l| l.node.id.as_str());
            return Some(StackDrop {
                ops: self.moves_before(&target, &roots, anchor),
                line: self.line_at(holder, &flow, k),
            });
        }
        let to = self.origin(&target)?;
        let mut ops = Vec::new();
        for layer in layers {
            let id = layer.node.id.as_str();
            let local = placement(layer)?;
            let from = self.parent_origin(id)?;
            if layer.parent() != target {
                ops.push(move_to(id, &target, None));
            }
            let x = round_clean(local.min.x + from.x + dx - to.x);
            let y = round_clean(local.min.y + from.y + dy - to.y);
            ops.push(set(id, "x", json!(x)));
            ops.push(set(id, "y", json!(y)));
        }
        Some(StackDrop { ops, line: None })
    }

    /// An arrow key on children of one stack moves them one place along it. `None` when the
    /// selection is not that.
    pub fn stack_step_ops(&self, ids: &[String], dx: f64, dy: f64) -> Option<Vec<SceneOp>> {
        let mut roots = self.effective_roots(ids);
        roots.sort_by_key(|id| self.layer_index(id));
        let parent = self.get(roots.first()?)?.parent().to_owned();
        let together = roots
            .iter()
            .all(|id| self.in_stack(id) && self.get(id).is_some_and(|l| l.parent() == parent));
        if !together {
            return None;
        }
        let step = match axis_of(self.get(&parent)?)? {
            Axis::Row => dx,
            Axis::Column => dy,
        };
        let flow: Vec<String> = self
            .flow(&parent, &HashSet::new())
            .iter()
            .map(|l| l.node.id.clone())
            .collect();
        let picked = |id: &&String| roots.contains(id);
        let free = |id: &&String| !roots.contains(id);
        if step == 0.0 {
            return Some(Vec::new());
        }
        if step < 0.0 {
            let first = flow.iter().position(|id| picked(&id))?;
            let anchor = flow[..first]
                .iter()
                .rev()
                .find(free)
                .or_else(|| flow.iter().find(free));
            return Some(self.moves_before(&parent, &roots, anchor.map(String::as_str)));
        }
        let last = flow.iter().rposition(|id| picked(&id))?;
        let passed = flow[last + 1..]
            .iter()
            .find(free)
            .or_else(|| flow.iter().rev().find(free));
        // Before whatever follows the one passed.
        let all = self.child_ids(&parent);
        let anchor = passed.and_then(|p| {
            let at = all.iter().position(|id| id == p)?;
            all[at + 1..].iter().find(free)
        });
        Some(self.moves_before(&parent, &roots, anchor.map(String::as_str)))
    }

    /// A layout setting of `id`. A frame that becomes a stack keeps its children in the order they
    /// stand in, at the spacing they have.
    pub fn layout_setting_ops(&self, id: &str, key: &str, value: Value) -> Vec<SceneOp> {
        let Some(layer) = self.get(id).filter(|l| !l.locked) else {
            return Vec::new();
        };
        let unset = value.is_null();
        if layer.node.meta.get(key) == Some(&value) || (unset && layer.node.meta.get(key).is_none())
        {
            return Vec::new();
        }
        let axis = match value.as_str() {
            Some("row") => Some(Axis::Row),
            Some("column") => Some(Axis::Column),
            _ => None,
        };
        let mut ops = vec![set(id, key, value)];
        let Some(axis) = axis.filter(|_| key == layout::LAYOUT && !self.is_stack(id)) else {
            return ops;
        };
        let mut flow: Vec<(&Layer, Aabb)> = self
            .flow(id, &HashSet::new())
            .into_iter()
            .filter_map(|l| Some((l, l.world?)))
            .collect();
        flow.sort_by(|a, b| middle(&a.1, axis).total_cmp(&middle(&b.1, axis)));
        if layer.node.meta.get(layout::GAP).is_none() {
            let boxes: Vec<Aabb> = flow.iter().map(|f| f.1).collect();
            ops.push(set(id, layout::GAP, json!(usual_gap(&boxes, axis))));
        }
        // The children it places trade places among themselves; the others stay where they are.
        let mut order = self.child_ids(id);
        let placed: HashSet<&str> = flow.iter().map(|f| f.0.node.id.as_str()).collect();
        let mut next = flow.iter().map(|f| f.0.node.id.clone());
        let wanted: Vec<String> = order
            .iter()
            .map(|c| {
                if placed.contains(c.as_str()) {
                    next.next().unwrap_or_else(|| c.clone())
                } else {
                    c.clone()
                }
            })
            .collect();
        for (i, child) in wanted.iter().enumerate() {
            if &order[i] != child {
                if let Some(from) = order.iter().position(|c| c == child) {
                    let moved = order.remove(from);
                    order.insert(i, moved);
                    ops.push(move_to(child, id, Some(i)));
                }
            }
        }
        ops
    }

    /// Puts the selected layers in a new stack that fits them, in the place of the topmost one.
    pub fn wrap_ops(&self, ids: &[String], client_id: &str) -> Option<Vec<SceneOp>> {
        let mut roots = self.effective_roots(ids);
        roots.sort_by_key(|id| self.layer_index(id));
        let mut layers: Vec<(&Layer, Aabb)> = roots
            .iter()
            .map(|id| {
                let l = self.get(id)?;
                Some((l, l.world?))
            })
            .collect::<Option<_>>()?;
        let parent = layers.last()?.0.parent().to_owned();
        let parent_kind = if parent == self.root {
            Some(SceneNodeKind::SpatialCanvas)
        } else {
            self.get(&parent).and_then(|l| l.kind)
        };
        let fits = layers.iter().all(|(l, _)| {
            takes_part(l)
                && l.kind
                    .is_some_and(|k| k.allowed_under(Some(SceneNodeKind::Frame)))
        });
        if !fits || !SceneNodeKind::Frame.allowed_under(parent_kind) {
            return None;
        }
        let at = self
            .child_ids(&parent)
            .iter()
            .position(|c| Some(c) == roots.last())
            .map(|i| i + 1);
        let spread = |axis: Axis| {
            let middles = layers.iter().map(|(_, w)| middle(w, axis));
            middles.clone().fold(f64::MIN, f64::max) - middles.fold(f64::MAX, f64::min)
        };
        let (axis, name) = if spread(Axis::Row) >= spread(Axis::Column) {
            (Axis::Row, "row")
        } else {
            (Axis::Column, "column")
        };
        layers.sort_by(|a, b| middle(&a.1, axis).total_cmp(&middle(&b.1, axis)));
        let boxes: Vec<Aabb> = layers.iter().map(|l| l.1).collect();
        let union = aabb_union(boxes.iter().copied())?;
        let local = to_local(union, self.origin(&parent)?);
        let meta: Map<String, Value> = [
            ("title", json!("Stack")),
            ("x", json!(local.min.x)),
            ("y", json!(local.min.y)),
            ("w", json!(union.width())),
            ("h", json!(union.height())),
            ("fill", json!("none")),
            ("stroke", json!("none")),
            (layout::LAYOUT, json!(name)),
            (layout::GAP, json!(usual_gap(&boxes, axis))),
            (layout::WIDTH_MODE, json!("fit")),
            (layout::HEIGHT_MODE, json!("fit")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        let mut ops = vec![SceneOp::Create {
            kind: SceneNodeKind::Frame,
            parent: Some(parent),
            index: at,
            client_id: Some(client_id.to_owned()),
            meta,
            text: None,
        }];
        let stack = format!("${client_id}");
        for (layer, _) in layers {
            let id = layer.node.id.as_str();
            let local = placement(layer)?;
            let from = self.parent_origin(id)?;
            ops.push(move_to(id, &stack, None));
            ops.push(set(id, "x", json!(local.min.x + from.x - union.min.x)));
            ops.push(set(id, "y", json!(local.min.y + from.y - union.min.y)));
        }
        Some(ops)
    }

    /// Where a layer made at `at` goes among the children of `parent`, when that is a stack.
    pub fn insert_index(&self, parent: &str, at: Point) -> Option<usize> {
        let axis = axis_of(self.get(parent)?)?;
        let flow = self.flow(parent, &HashSet::new());
        let next = flow.get(Self::place_in(&flow, axis, at))?;
        self.child_ids(parent)
            .iter()
            .position(|c| *c == next.node.id)
    }
}
