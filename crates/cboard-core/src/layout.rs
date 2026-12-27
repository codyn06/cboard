//! Auto layout (#412): a frame or component master with `layout: "row" | "column"` places its
//! children. The computed `x`, `y`, `w`, `h` are saved in the scene, so every computer must get
//! the same numbers: all arithmetic is on whole pixels, and text is estimated from its characters.

use crate::scene::SceneNodeKind;
use serde_json::Value;

pub const LAYOUT: &str = "layout";
pub const GAP: &str = "layout_gap";
pub const PADDING: &str = "layout_padding";
pub const ALIGN: &str = "layout_align";
pub const JUSTIFY: &str = "layout_justify";
pub const WIDTH_MODE: &str = "layout_w";
pub const HEIGHT_MODE: &str = "layout_h";
pub const ABSOLUTE: &str = "layout_absolute";

const MAX_SPACE: i64 = 10_000;
const MAX_SIZE: i64 = 1_000_000;
const MAX_POS: i64 = 10_000_000;

/// Widths of the characters from space to `~`, in hundredths of the font size: for each the wider
/// one of Segoe UI and Arial, so a line comes out a little longer than the app draws it.
const ADVANCE: [u8; 95] = [
    28, 29, 40, 60, 56, 89, 80, 23, 34, 34, 42, 69, 28, 40, 28, 39, 56, 56, 56, 56, 56, 56, 56, 56,
    56, 56, 28, 28, 69, 69, 69, 56, 102, 67, 67, 73, 73, 67, 62, 78, 73, 28, 50, 67, 56, 90, 75,
    78, 67, 78, 73, 67, 62, 73, 67, 95, 67, 67, 62, 31, 38, 31, 69, 56, 34, 56, 59, 50, 59, 56, 32,
    59, 57, 25, 25, 50, 25, 87, 57, 59, 59, 59, 35, 50, 34, 57, 50, 73, 50, 50, 50, 34, 26, 34, 69,
];

/// One scene node. Siblings are laid out in the order they appear in the slice.
pub struct Node<'a> {
    pub kind: Option<SceneNodeKind>,
    /// Index of the parent in the same slice.
    pub parent: Option<usize>,
    pub meta: &'a Value,
    pub text: &'a str,
    /// What a copy of a component measures; it need not store that.
    pub size: Option<(f64, f64)>,
}

/// A value the layout decides: `key` is `x`, `y`, `w` or `h`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub node: usize,
    pub key: &'static str,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Row,
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeMode {
    Fixed,
    Fit,
    Fill,
}

/// The direction `layout` asks for; `None` when this node is not a stack.
pub fn stack_axis(kind: Option<SceneNodeKind>, meta: &Value) -> Option<Axis> {
    if !matches!(
        kind,
        Some(SceneNodeKind::Frame | SceneNodeKind::ComponentMaster)
    ) {
        return None;
    }
    match meta.get(LAYOUT)?.as_str()? {
        "row" => Some(Axis::Row),
        "column" => Some(Axis::Column),
        _ => None,
    }
}

pub fn size_mode(meta: &Value, key: &str) -> SizeMode {
    match meta.get(key).and_then(Value::as_str) {
        Some("fit") => SizeMode::Fit,
        Some("fill") => SizeMode::Fill,
        _ => SizeMode::Fixed,
    }
}

/// Whether a node takes a place in the stack around it.
pub fn takes_part(kind: Option<SceneNodeKind>, meta: &Value) -> bool {
    use SceneNodeKind as K;
    let boxed = match kind {
        Some(
            K::Frame
            | K::Group
            | K::TextNode
            | K::ImageNode
            | K::ComponentInstance
            | K::ComponentMaster
            | K::VectorPath
            | K::BooleanOp
            | K::VariantSet,
        ) => true,
        Some(K::RichBlock) => number(meta, "w").is_some() && number(meta, "h").is_some(),
        _ => false,
    };
    let set = |key| meta.get(key) == Some(&Value::Bool(true));
    boxed && !set("hidden") && !set(ABSOLUTE)
}

/// Top, right, bottom and left padding: one number, or a list of four.
pub fn padding(meta: &Value) -> [i64; 4] {
    let space = |v: Option<&Value>| whole(v).map_or(0, |v| v.clamp(0, MAX_SPACE));
    match meta.get(PADDING) {
        Some(Value::Array(sides)) if sides.len() == 4 => {
            std::array::from_fn(|i| space(sides.get(i)))
        }
        one => [space(one); 4],
    }
}

fn whole(v: Option<&Value>) -> Option<i64> {
    whole_number(v?.as_f64()?)
}

fn whole_number(v: f64) -> Option<i64> {
    // The cast saturates, and every use clamps further.
    v.is_finite().then(|| v.round() as i64)
}

fn number(meta: &Value, key: &str) -> Option<i64> {
    whole(meta.get(key))
}

/// The size of a `TextNode` as `(width, height)`: a little more than the app draws, and the same on
/// every computer. Lines break only where the text does, as on the canvas.
pub fn text_size(text: &str, meta: &Value) -> (i64, i64) {
    let font = meta
        .get("font_size")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(16.0)
        .clamp(6.0, 256.0);
    let advance = |c: char| -> u64 {
        match c {
            ' '..='~' => u64::from(ADVANCE[c as usize - 32]),
            '\t' => 136,
            '\r' => 0,
            c if (c as u32) >= 0x1f000 => 137,
            c if (c as u32) >= 0x1100 => 100,
            _ => 62,
        }
    };
    let (mut widest, mut lines) = (0u64, 0u64);
    for line in text.split('\n') {
        widest = widest.max(line.chars().map(advance).sum());
        lines += 1;
    }
    // Font sizes in quarter pixels, so the products are exact.
    let quarters = (font * 4.0).round() as u64;
    let w = widest.saturating_mul(quarters).div_ceil(400);
    let h = lines.saturating_mul(quarters * 5).div_ceil(16);
    let clamp = |v: u64| v.clamp(1, MAX_SIZE as u64) as i64;
    (clamp(w), clamp(h))
}

struct Tree<'n, 'a> {
    nodes: &'n [Node<'a>],
    children: Vec<Vec<usize>>,
    /// Parents before children. Nodes in a parent loop are left out.
    order: Vec<usize>,
}

impl Tree<'_, '_> {
    fn flow(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        self.children[n]
            .iter()
            .copied()
            .filter(|&c| takes_part(self.nodes[c].kind, self.nodes[c].meta))
    }

    fn is_group(&self, n: usize) -> bool {
        self.nodes[n].kind == Some(SceneNodeKind::Group)
    }

    fn mode(&self, n: usize, axis: usize) -> SizeMode {
        let own = size_mode(self.nodes[n].meta, [WIDTH_MODE, HEIGHT_MODE][axis]);
        match self.nodes[n].kind {
            Some(SceneNodeKind::Group) => SizeMode::Fit,
            // Its size already fits what it holds.
            Some(SceneNodeKind::ComponentInstance) if own == SizeMode::Fit => SizeMode::Fixed,
            _ => own,
        }
    }

    fn stored(&self, n: usize, axis: usize) -> Option<i64> {
        let node = &self.nodes[n];
        match node.size {
            Some((w, h)) => whole_number([w, h][axis]),
            None => number(node.meta, ["w", "h"][axis]),
        }
    }

    fn stored_or_default(&self, n: usize, axis: usize) -> i64 {
        let default = match self.nodes[n].kind {
            Some(SceneNodeKind::TextNode) => [180, 36],
            _ => [160, 100],
        };
        self.stored(n, axis)
            .unwrap_or(default[axis])
            .clamp(1, MAX_SIZE)
    }
}

/// What one axis works out for every node.
struct Sizes {
    /// Where the children of a group start and end, from the group's own origin.
    extent: Vec<(i64, i64)>,
    size: Vec<i64>,
}

/// Lengths along `axis` (0 across, 1 down): first what each node asks for, children before their
/// parent, then what each gets, parents first.
fn sizes(t: &Tree, axis: usize) -> Sizes {
    let count = t.nodes.len();
    let mut content: Vec<Option<i64>> = vec![None; count];
    let mut hint = vec![0i64; count];
    let mut extent = vec![(0i64, 0i64); count];
    // The size of a node that no stack sizes.
    let free = |t: &Tree, hint: &[i64], n: usize| {
        if t.mode(n, axis) == SizeMode::Fit {
            hint[n]
        } else {
            t.stored_or_default(n, axis)
        }
    };
    let along = |n: usize| {
        stack_axis(t.nodes[n].kind, t.nodes[n].meta).map(|d| (d == Axis::Column) as usize == axis)
    };
    // The nodes as long as what they hold: those that fit it, and those filling along such a
    // stack, which has no room to share out.
    let mut hugs = vec![false; count];
    for &n in &t.order {
        hugs[n] = match t.mode(n, axis) {
            SizeMode::Fixed => false,
            SizeMode::Fit => true,
            SizeMode::Fill => t.nodes[n].parent.is_some_and(|p| {
                hugs[p] && along(p) == Some(true) && takes_part(t.nodes[n].kind, t.nodes[n].meta)
            }),
        };
    }
    for &n in t.order.iter().rev() {
        let node = &t.nodes[n];
        content[n] = if let Some(direction) = stack_axis(node.kind, node.meta) {
            let main = (direction == Axis::Column) as usize == axis;
            let kids: Vec<usize> = t.flow(n).collect();
            // A length the stack hands out is not one the child asks for, or writing it down would
            // change the next layout. Such a child asks only for what it holds.
            let asked = kids.iter().filter_map(|&k| match t.mode(k, axis) {
                SizeMode::Fill if !(main && hugs[n]) => content[k],
                _ => Some(hint[k]),
            });
            let inner = if main {
                let gap = number(node.meta, GAP).map_or(0, |v| v.clamp(0, MAX_SPACE));
                asked
                    .reduce(|a, b| a.saturating_add(b))
                    .map(|all| all.saturating_add(gap.saturating_mul(kids.len() as i64 - 1)))
            } else {
                // When all of them fill, they are as wide as the widest, which stays so.
                asked
                    .max()
                    .or_else(|| kids.iter().filter(|_| hugs[n]).map(|&k| hint[k]).max())
            };
            let pad = padding(node.meta);
            let around = [pad[3] + pad[1], pad[0] + pad[2]][axis];
            inner.map(|v| v.saturating_add(around))
        } else if node.kind == Some(SceneNodeKind::TextNode) {
            let (w, h) = text_size(node.text, node.meta);
            Some([w, h][axis])
        } else if t.is_group(n) {
            let ends = t.flow(n).map(|c| {
                let at = number(t.nodes[c].meta, ["x", "y"][axis])
                    .unwrap_or(0)
                    .clamp(-MAX_POS, MAX_POS)
                    + if t.is_group(c) { extent[c].0 } else { 0 };
                let len = if t.is_group(c) {
                    extent[c].1 - extent[c].0
                } else {
                    free(t, &hint, c)
                };
                (at, at + len)
            });
            let all = ends.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
            extent[n] = all.unwrap_or((0, 0));
            all.map(|(from, to)| to - from)
        } else {
            None
        };
        hint[n] = match t.mode(n, axis) {
            SizeMode::Fixed => t.stored_or_default(n, axis),
            _ => content[n].unwrap_or_else(|| t.stored_or_default(n, axis)),
        }
        .clamp(1, MAX_SIZE);
    }

    let mut size: Vec<i64> = vec![0; count];
    for &n in &t.order {
        if size[n] == 0 {
            size[n] = free(t, &hint, n);
        }
        let node = &t.nodes[n];
        let Some(direction) = stack_axis(node.kind, node.meta) else {
            continue;
        };
        let pad = padding(node.meta);
        let inner = size[n] - [pad[3] + pad[1], pad[0] + pad[2]][axis];
        let kids: Vec<usize> = t.flow(n).collect();
        if (direction == Axis::Column) as usize != axis {
            for k in kids {
                size[k] = match t.mode(k, axis) {
                    SizeMode::Fill => inner.clamp(1, MAX_SIZE),
                    _ => hint[k],
                };
            }
            continue;
        }
        let filling = |&k: &usize| !hugs[n] && t.mode(k, axis) == SizeMode::Fill;
        let gap = number(node.meta, GAP).map_or(0, |v| v.clamp(0, MAX_SPACE));
        let taken: i64 = kids.iter().filter(|k| !filling(k)).map(|&k| hint[k]).sum();
        let gaps = gap.saturating_mul((kids.len() as i64 - 1).max(0));
        let left = inner.saturating_sub(taken).saturating_sub(gaps).max(0);
        let fills = kids.iter().filter(|k| filling(k)).count() as i64;
        let mut at = 0;
        for k in kids {
            size[k] = if filling(&k) {
                let one = left / fills + i64::from(at < left % fills);
                at += 1;
                one.clamp(1, MAX_SIZE)
            } else {
                hint[k]
            };
        }
    }
    Sizes { extent, size }
}

/// Every value the stacks in `nodes` decide, whether or not it is already stored.
pub fn targets(nodes: &[Node]) -> Vec<Target> {
    let count = nodes.len();
    let mut children = vec![Vec::new(); count];
    let mut order = Vec::with_capacity(count);
    for (i, node) in nodes.iter().enumerate() {
        match node.parent {
            Some(p) if p < count => children[p].push(i),
            _ => order.push(i),
        }
    }
    let mut next = 0;
    while next < order.len() {
        order.extend_from_slice(&children[order[next]]);
        next += 1;
    }
    let t = Tree {
        nodes,
        children,
        order,
    };
    if !t
        .order
        .iter()
        .any(|&n| stack_axis(nodes[n].kind, nodes[n].meta).is_some())
    {
        return Vec::new();
    }
    let axes = [sizes(&t, 0), sizes(&t, 1)];

    let mut out = Vec::new();
    let mut put = |node: usize, key: &'static str, value: i64| {
        out.push(Target {
            node,
            key,
            value: value.clamp(-MAX_POS, MAX_POS) as f64,
        });
    };
    let mut placed = vec![false; count];
    for &n in &t.order {
        let node = &nodes[n];
        let Some(direction) = stack_axis(node.kind, node.meta) else {
            continue;
        };
        // A stack that no stack places still takes the size of its contents.
        if !placed[n] {
            for (axis, key) in ["w", "h"].into_iter().enumerate() {
                if t.mode(n, axis) == SizeMode::Fit {
                    put(n, key, axes[axis].size[n]);
                }
            }
        }
        let main = (direction == Axis::Column) as usize;
        let cross = 1 - main;
        let pad = padding(node.meta);
        let start = [pad[3], pad[0]];
        let inner = |axis: usize| axes[axis].size[n] - [pad[3] + pad[1], pad[0] + pad[2]][axis];
        let kids: Vec<usize> = t.flow(n).collect();
        let gaps = (kids.len() as i64 - 1).max(0);
        let gap = number(node.meta, GAP).map_or(0, |v| v.clamp(0, MAX_SPACE));
        let used = kids
            .iter()
            .map(|&k| axes[main].size[k])
            .sum::<i64>()
            .saturating_add(gap.saturating_mul(gaps));
        let free = inner(main).saturating_sub(used);
        let justify = node.meta.get(JUSTIFY).and_then(Value::as_str);
        let align = node.meta.get(ALIGN).and_then(Value::as_str);
        let between = if justify == Some("space_between") && gaps > 0 {
            free.max(0)
        } else {
            0
        };
        let mut at = start[main]
            + match justify {
                Some("center") => free.div_euclid(2),
                Some("end") => free,
                _ => 0,
            };
        for (i, k) in kids.into_iter().enumerate() {
            placed[k] = true;
            let len = [axes[0].size[k], axes[1].size[k]];
            let mut pos = [0; 2];
            pos[main] = at;
            pos[cross] = start[cross]
                + match align {
                    Some("center") => (inner(cross) - len[cross]).div_euclid(2),
                    Some("end") => inner(cross) - len[cross],
                    _ => 0,
                };
            at = at.saturating_add(len[main]).saturating_add(gap);
            if (i as i64) < gaps {
                at += between / gaps + i64::from((i as i64) < between % gaps);
            }
            for (axis, (at_key, len_key)) in [("x", "w"), ("y", "h")].into_iter().enumerate() {
                if t.is_group(k) {
                    put(k, at_key, pos[axis] - axes[axis].extent[k].0);
                    continue;
                }
                put(k, at_key, pos[axis]);
                // A layer with no size gets one, except a copy, which follows its main.
                let unsized_box = t.stored(k, axis).is_none()
                    && nodes[k].kind != Some(SceneNodeKind::ComponentInstance);
                if t.mode(k, axis) != SizeMode::Fixed || unsized_box {
                    put(k, len_key, len[axis]);
                }
            }
        }
    }
    out
}

/// Whether `target` is not what its node stores.
pub fn differs(nodes: &[Node], target: &Target) -> bool {
    nodes[target.node]
        .meta
        .get(target.key)
        .and_then(Value::as_f64)
        != Some(target.value)
}

/// The values to write so the stored boxes match the layout.
pub fn changes(nodes: &[Node]) -> Vec<Target> {
    let mut out = targets(nodes);
    out.retain(|t| differs(nodes, t));
    out
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
