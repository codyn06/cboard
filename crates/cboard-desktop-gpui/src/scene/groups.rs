//! Canvas groups. A group stores `x`, `y`, `w`, `h` like a frame: its children are placed from
//! `x`, `y`, and the box is kept around them. The app measures a group from its children, so a
//! box that another writer left stale or never set does not move anything.

use super::{aabb_union, meta_num, round_clean, DesignScene, Layer, MIN_SIZE};
use cboard_canvas::design::{to_local, to_world};
use cboard_canvas::{Aabb, Point};
use cboard_core::scene::{SceneNodeKind, SceneOp, MAX_OPS_PER_CALL};
use cboard_core::undo::CreatedNode;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Stored and measured geometry closer than this are the same.
const EPS: f64 = 1e-6;

/// Why a selection cannot be grouped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupRefusal {
    /// Nothing selected has a place on the page.
    Nothing,
    /// Something selected may not sit in a group, or the group may not sit where it would go.
    Placement,
}

/// A group covers its children. `layers` lists parents before children.
pub(super) fn measure(layers: &mut [Layer], origins: &HashMap<String, Point>, root: &str) {
    let mut covered: HashMap<String, Aabb> = HashMap::new();
    for layer in layers.iter_mut().rev() {
        if layer.kind == Some(SceneNodeKind::Group) {
            let parent = layer.parent();
            let origin = if parent == root {
                Some(Point::new(0.0, 0.0))
            } else {
                origins.get(parent).copied()
            };
            layer.world = covered.get(&layer.node.id).copied();
            layer.local = layer.world.zip(origin).map(|(w, o)| to_local(w, o));
        }
        if let (Some(world), Some(parent)) = (layer.world, layer.node.parent.clone()) {
            let all = aabb_union(covered.get(&parent).copied().into_iter().chain([world]));
            covered.extend(all.map(|b| (parent, b)));
        }
    }
}

fn set(node: &str, key: &str, value: f64) -> SceneOp {
    SceneOp::SetMeta {
        node: node.to_owned(),
        key: key.to_owned(),
        value: json!(value),
    }
}

/// Moves what `layer` stores by `(dx, dy)`, so it stays where it is under another origin.
fn shift_ops(layer: &Layer, dx: f64, dy: f64) -> impl Iterator<Item = SceneOp> + '_ {
    [("x", dx), ("y", dy)]
        .into_iter()
        .filter_map(move |(key, delta)| {
            let stored = meta_num(&layer.node.meta, key)
                .or_else(|| (layer.kind == Some(SceneNodeKind::Group)).then_some(0.0))?;
            (delta != 0.0).then(|| set(&layer.node.id, key, stored + delta))
        })
}

impl DesignScene {
    pub fn is_group(&self, id: &str) -> bool {
        self.get(id)
            .is_some_and(|l| l.kind == Some(SceneNodeKind::Group))
    }

    /// Whether `id` sits on something that paints a background, which a group, a main component
    /// and a copy do not.
    pub fn on_a_surface(&self, id: &str) -> bool {
        self.ancestors(id).iter().any(|a| {
            !self.is_composite(a)
                && self
                    .get(a)
                    .is_none_or(|l| l.kind != Some(SceneNodeKind::ComponentMaster))
        })
    }

    /// A group or a copy: a press takes it whole, and a second one goes inside.
    pub fn is_composite(&self, id: &str) -> bool {
        self.get(id).is_some_and(|l| {
            matches!(
                l.kind,
                Some(SceneNodeKind::Group | SceneNodeKind::ComponentInstance)
            )
        })
    }

    fn child_layers(&self, id: &str) -> impl Iterator<Item = &Layer> {
        self.children
            .get(id)
            .into_iter()
            .flatten()
            .map(|&i| &self.layers[i])
    }

    /// Puts the selected layers in a new group at the place of the topmost one. Each keeps its
    /// place on the page and its order among the others grouped.
    pub fn group_ops(&self, ids: &[String], client_id: &str) -> Result<Vec<SceneOp>, GroupRefusal> {
        let mut roots = self.effective_roots(ids);
        roots.sort_by_key(|id| self.layer_index(id));
        let layers: Vec<&Layer> = roots.iter().filter_map(|id| self.get(id)).collect();
        let top = *layers.last().ok_or(GroupRefusal::Nothing)?;
        let union =
            aabb_union(layers.iter().filter_map(|l| l.world)).ok_or(GroupRefusal::Nothing)?;
        let parent = top.parent();
        let parent_kind = if parent == self.root {
            Some(SceneNodeKind::SpatialCanvas)
        } else {
            self.get(parent).and_then(|l| l.kind)
        };
        let fits = |l: &&Layer| {
            l.kind
                .is_some_and(|k| k.allowed_under(Some(SceneNodeKind::Group)))
        };
        if !SceneNodeKind::Group.allowed_under(parent_kind) || !layers.iter().all(fits) {
            return Err(GroupRefusal::Placement);
        }
        let at = self
            .child_layers(parent)
            .position(|l| l.node.id == top.node.id)
            .map(|i| i + 1);
        let origin = self.origin(parent).ok_or(GroupRefusal::Nothing)?;
        let local = to_local(union, origin);
        let meta: Map<String, Value> = [
            ("x", local.min.x),
            ("y", local.min.y),
            ("w", union.width()),
            ("h", union.height()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), json!(v)))
        .collect();
        let group = format!("${client_id}");
        let mut ops = vec![SceneOp::Create {
            kind: SceneNodeKind::Group,
            parent: Some(parent.to_owned()),
            index: at,
            client_id: Some(client_id.to_owned()),
            meta,
            text: None,
        }];
        for layer in layers {
            let from = if layer.parent() == parent {
                origin
            } else {
                self.origin(layer.parent()).ok_or(GroupRefusal::Nothing)?
            };
            ops.push(SceneOp::Move {
                node: layer.node.id.clone(),
                parent: Some(group.clone()),
                index: None,
            });
            ops.extend(shift_ops(layer, from.x - union.min.x, from.y - union.min.y));
        }
        Ok(ops)
    }

    /// The writes that dissolve the selected groups, and the layers that were in them.
    pub fn ungroup_ops(&self, ids: &[String]) -> (Vec<SceneOp>, Vec<String>) {
        let mut groups = self.effective_roots(ids);
        groups.retain(|id| self.is_group(id));
        groups.sort_by_key(|id| self.layer_index(id));
        let (mut ops, mut released) = (Vec::new(), Vec::new());
        // How far earlier groups of the same parent have pushed the later ones along.
        let mut pushed: HashMap<&str, usize> = HashMap::new();
        for group in groups.iter().filter_map(|id| self.get(id)) {
            let parent = group.parent();
            let place = self
                .child_layers(parent)
                .position(|l| l.node.id == group.node.id)
                .unwrap_or_default();
            let at = place + pushed.get(parent).copied().unwrap_or_default();
            let offset = |key| meta_num(&group.node.meta, key).unwrap_or(0.0);
            let mut count = 0;
            for child in self.child_layers(&group.node.id) {
                ops.push(SceneOp::Move {
                    node: child.node.id.clone(),
                    parent: Some(parent.to_owned()),
                    index: Some(at + count),
                });
                ops.extend(shift_ops(child, offset("x"), offset("y")));
                released.push(child.node.id.clone());
                count += 1;
            }
            ops.push(SceneOp::Delete {
                node: group.node.id.clone(),
            });
            // Wraps to one less for a group that had nothing in it.
            let total = pushed.entry(parent).or_default();
            *total = total.wrapping_add(count.wrapping_sub(1));
        }
        (ops, released)
    }

    /// `ops` plus what keeps groups right, in the same write: a group they leave empty goes, and
    /// the stored box of a group follows its children.
    pub fn tidy_groups(&self, mut ops: Vec<SceneOp>) -> Vec<SceneOp> {
        // Children that are not loaded would be taken for none.
        if self.truncated {
            return ops;
        }
        let mut touched: Vec<&str> = Vec::new();
        for op in &ops {
            match op {
                SceneOp::Create { parent, .. } => touched.extend(parent.as_deref()),
                SceneOp::Move { node, parent, .. } => {
                    touched.push(node);
                    touched.extend(parent.as_deref());
                }
                SceneOp::Delete { node } => touched.push(node),
                SceneOp::SetMeta { node, key, .. } if ["x", "y", "w", "h"].contains(&&**key) => {
                    touched.push(node)
                }
                _ => {}
            }
        }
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
        let chain = |s: &DesignScene, id: &str| -> Vec<String> {
            let mut all = s.ancestors(id);
            all.push(id.to_owned());
            all.retain(|g| s.is_group(g));
            all
        };
        let mut groups: HashSet<String> = touched.iter().flat_map(|id| chain(self, id)).collect();
        // Most writes touch no group.
        if groups.is_empty() {
            return ops;
        }
        let after = self.apply_ops(&ops, &created);
        groups.extend(touched.iter().flat_map(|id| chain(&after, id)));
        let mut groups: Vec<String> = groups.into_iter().collect();
        // Deepest first, so an emptied group is known before the one around it.
        groups.sort_by_key(|g| {
            let s = if after.get(g).is_some() { &after } else { self };
            (std::cmp::Reverse(s.ancestors(g).len()), s.layer_index(g))
        });

        let mut emptied: HashSet<&str> = HashSet::new();
        let mut fitted: Vec<(String, &'static str)> = Vec::new();
        let mut values: HashMap<(String, &'static str), f64> = HashMap::new();
        for g in &groups {
            let Some(group) = after.get(g) else { continue };
            let kids: Vec<&Layer> = after
                .child_layers(g)
                .filter(|l| !emptied.contains(l.node.id.as_str()))
                .collect();
            if kids.is_empty() {
                if self.has_children(g) {
                    emptied.insert(g);
                }
                continue;
            }
            let (Some(union), Some(at), Some(origin)) = (
                aabb_union(kids.iter().filter_map(|l| l.world)),
                after.origin(g),
                after.parent_origin(g),
            ) else {
                continue;
            };
            let (dx, dy) = (union.min.x - at.x, union.min.y - at.y);
            let mut put = |layer: &Layer, key: &'static str, to: &dyn Fn(f64) -> f64| {
                let id = (layer.node.id.clone(), key);
                let stored = values.get(&id).copied().or(meta_num(&layer.node.meta, key));
                let next = to(stored.unwrap_or(0.0));
                let stale = stored.is_none_or(|v| (v - next).abs() > EPS);
                if stale && values.insert(id.clone(), next).is_none() {
                    fitted.push(id);
                }
            };
            let local = to_local(union, origin);
            put(group, "x", &|_| local.min.x);
            put(group, "y", &|_| local.min.y);
            put(group, "w", &|_| union.width());
            put(group, "h", &|_| union.height());
            for kid in kids {
                for (key, delta) in [("x", dx), ("y", dy)] {
                    let has = meta_num(&kid.node.meta, key).is_some()
                        || kid.kind == Some(SceneNodeKind::Group);
                    if has && delta.abs() > EPS {
                        put(kid, key, &|v| v - delta);
                    }
                }
            }
        }

        let gone: Vec<SceneOp> = groups
            .iter()
            .filter(|g| emptied.contains(g.as_str()))
            .filter(|g| after.get(g).is_some_and(|l| !emptied.contains(l.parent())))
            .map(|g| SceneOp::Delete { node: g.clone() })
            .collect();
        ops.extend(gone);
        // Boxes left stale still show right, so they give way to the write limit.
        if ops.len() + fitted.len() <= MAX_OPS_PER_CALL {
            ops.extend(fitted.iter().map(|id| set(&id.0, id.1, values[id])));
        }
        ops
    }

    /// The layers a resize of group `id` to `new_local` changes, each with its box in its parent
    /// and on the page. Contents scale with the group; what is in a frame stays put in the frame.
    pub fn scaled_group(&self, id: &str, new_local: &Aabb) -> Vec<(String, Aabb, Aabb)> {
        let mut out = Vec::new();
        if let (Some(group), Some(origin)) = (self.get(id), self.parent_origin(id)) {
            self.scale(group, *new_local, origin, &mut out);
        }
        out
    }

    fn scale(&self, group: &Layer, new: Aabb, origin: Point, out: &mut Vec<(String, Aabb, Aabb)>) {
        let id = &group.node.id;
        let (Some(old), Some(world)) = (group.local, group.world) else {
            return;
        };
        let placed = to_world(new, origin);
        out.push((id.clone(), new, placed));
        let ratio = |new: f64, old: f64| if old > 0.0 { new / old } else { 1.0 };
        let (sx, sy) = (
            ratio(new.width(), old.width()),
            ratio(new.height(), old.height()),
        );
        let size = |was: f64, s: f64| round_clean(was * s).max(was.min(MIN_SIZE));
        for child in self.child_layers(id) {
            let Some(was) = child.world else { continue };
            let local = Aabb::from_xywh(
                round_clean((was.min.x - world.min.x) * sx),
                round_clean((was.min.y - world.min.y) * sy),
                size(was.width(), sx),
                size(was.height(), sy),
            );
            if child.kind == Some(SceneNodeKind::Group) {
                self.scale(child, local, placed.min, out);
                continue;
            }
            let now = to_world(local, placed.min);
            out.push((child.node.id.clone(), local, now));
            for inner in self.descendants(&child.node.id) {
                let layer = self.get(&inner);
                if let Some((l, w)) = layer.and_then(|l| l.local.zip(l.world)) {
                    let shift = Point::new(now.min.x - was.min.x, now.min.y - was.min.y);
                    out.push((inner, l, to_world(w, shift)));
                }
            }
        }
    }

    pub(super) fn group_resize_ops(&self, id: &str, new_local: &Aabb) -> Option<Vec<SceneOp>> {
        let mut ops = Vec::new();
        for (node, to, _) in self.scaled_group(id, new_local) {
            let layer = self.get(&node)?;
            // Layers inside a frame keep what they store.
            if layer.local == Some(to) && node != id {
                continue;
            }
            for (key, next) in [
                ("x", to.min.x),
                ("y", to.min.y),
                ("w", to.width()),
                ("h", to.height()),
            ] {
                if meta_num(&layer.node.meta, key).is_none_or(|v| (v - next).abs() > EPS) {
                    ops.push(set(&node, key, next));
                }
            }
        }
        (!ops.is_empty()).then_some(ops)
    }

    /// The layer a press on `hit` takes: the outermost group not already entered, where a group is
    /// entered when something inside it is selected.
    pub fn selection_target(&self, hit: &str, selected: &[String]) -> String {
        let entered: HashSet<String> = selected.iter().flat_map(|id| self.ancestors(id)).collect();
        self.ancestors(hit)
            .into_iter()
            .rev()
            .find(|a| self.is_composite(a) && !entered.contains(a))
            .unwrap_or_else(|| hit.to_owned())
    }

    /// One level inside group `target` on the way to `hit`.
    pub fn enter_group(&self, target: &str, hit: &str) -> Option<String> {
        if target == hit || !self.is_composite(target) {
            return None;
        }
        let up = self.ancestors(hit);
        let at = up.iter().position(|a| a == target)?;
        let inside = up[..at].iter().rev().find(|a| self.is_composite(a));
        Some(inside.map_or_else(|| hit.to_owned(), Clone::clone))
    }

    /// What selecting all of `ids` at once takes: whole groups instead of their contents.
    pub fn at_selection_level(&self, ids: Vec<String>, selected: &[String]) -> Vec<String> {
        let mut seen = HashSet::new();
        ids.iter()
            .filter(|id| !self.is_group(id))
            .map(|id| self.selection_target(id, selected))
            .filter(|id| seen.insert(id.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests;
