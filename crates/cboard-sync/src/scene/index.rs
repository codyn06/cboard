//! The light part of the projection, kept next to the loaded document so that a write works out only
//! the rows it changed (#424).
//!
//! INV: [`super::project`] defines the projection. After [`Index::update`] returns a [`Part`], the
//! rows and links it was built from plus that part are what `project` returns now. When a change
//! can reach rows this module does not follow, `update` returns `None` and the caller rebuilds.

use super::{
    alive, links_of, read_content, storage, walk, well_formed, Content, LinkRow, Links, SceneRow,
    Walked, BACKLINKS, SCENE_TREE, TOKENS,
};
use cboard_core::scene::{LinkKind, SceneError, SceneNodeKind};
use loro::event::{Diff, DiffEvent};
use loro::{ContainerID, Index as At, LoroDoc, LoroTree, LoroValue, TreeID, ValueOrContainer};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

/// What a write changed, taken from the document's own events. That covers remote updates and the
/// values auto layout writes as well as the operations of the write.
#[derive(Default)]
pub(crate) struct Touched {
    /// Nodes that were created, moved, deleted or brought back.
    placed: HashSet<TreeID>,
    /// Nodes whose meta or text changed.
    content: HashSet<TreeID>,
    /// Keys of the backlinks map that changed: a remote update carries its own.
    backlinks: HashSet<String>,
    unknown: bool,
}

impl Touched {
    pub(crate) fn note(&mut self, event: &DiffEvent) {
        for c in &event.events {
            let node = c.path.iter().rev().find_map(|(_, at)| match at {
                At::Node(id) => Some(*id),
                _ => None,
            });
            let root = match c.path.first().map(|(id, _)| id).unwrap_or(c.target) {
                ContainerID::Root { name, .. } => name.as_ref(),
                ContainerID::Normal { .. } => "",
            };
            match (root, &c.diff, node) {
                _ if c.is_unknown => self.unknown = true,
                (SCENE_TREE, Diff::Tree(t), _) => {
                    self.placed.extend(t.diff.iter().map(|item| item.target))
                }
                (SCENE_TREE, _, Some(node)) => {
                    self.content.insert(node);
                }
                (BACKLINKS, Diff::Map(m), _) => self
                    .backlinks
                    .extend(m.updated.keys().map(|k| k.to_string())),
                // Styles reach the scene as meta of the layers that use them.
                (TOKENS, ..) => {}
                _ => self.unknown = true,
            }
        }
    }
}

/// One node of the last projection.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Seen {
    pub parent: Option<TreeID>,
    pub kind: Option<SceneNodeKind>,
    pub position: i64,
    pub depth: i64,
    /// Valid as far as the node itself goes; its place decides the rest.
    pub fit: bool,
    pub valid: bool,
}

/// Where a row whose content did not change is now.
pub(crate) struct Place {
    pub node_id: String,
    pub parent_id: Option<String>,
    pub position: i64,
    pub depth: i64,
    pub valid: bool,
}

/// The rows and links that one write changed.
#[derive(Default)]
pub(crate) struct Part {
    /// Rows that are new or whose content may have changed.
    pub rows: Vec<SceneRow>,
    pub places: Vec<Place>,
    pub gone: Vec<String>,
    /// All links of each node whose links changed.
    pub links: Vec<(String, Links)>,
    targets: HashSet<String>,
}

#[derive(Default)]
struct Work {
    content: HashMap<TreeID, Content>,
    placed: HashSet<TreeID>,
    /// Nodes that became valid or invalid.
    flipped: HashSet<TreeID>,
    /// Nodes that are no longer under the parent they had.
    left: Vec<TreeID>,
    gone: Vec<TreeID>,
}

#[derive(Default)]
pub(crate) struct Index {
    seen: HashMap<TreeID, Seen>,
    children: HashMap<Option<TreeID>, Vec<TreeID>>,
    legacy: HashMap<TreeID, String>,
    /// How many live nodes carry each legacy id. Only one of them is valid.
    legacy_count: HashMap<String, usize>,
    links: HashMap<TreeID, Links>,
    /// The sources of each link target, in the order the backlinks map lists them.
    back: HashMap<String, BTreeSet<(String, LinkKind)>>,
}

fn parent_of(tree: &LoroTree, id: TreeID) -> Option<TreeID> {
    match tree.parent(id)? {
        loro::TreeParentId::Node(p) => Some(p),
        _ => None,
    }
}

impl Index {
    /// The whole projection, and the index of it.
    pub(crate) fn build(doc: &LoroDoc) -> (Self, Vec<SceneRow>, Vec<LinkRow>) {
        let mut index = Self::default();
        let (mut rows, mut all) = (Vec::new(), Vec::new());
        for Walked {
            id,
            seen,
            row,
            links,
        } in walk(doc)
        {
            index.seen.insert(id, seen);
            index.children.entry(seen.parent).or_default().push(id);
            if let Some(l) = &row.legacy_id {
                *index.legacy_count.entry(l.clone()).or_default() += 1;
                index.legacy.insert(id, l.clone());
            }
            all.extend(links.iter().map(|(kind, target)| LinkRow {
                source: row.node_id.clone(),
                kind: *kind,
                target: target.clone(),
            }));
            index.set_links(id, links, &mut HashSet::new());
            rows.push(row);
        }
        all.sort();
        (index, rows, all)
    }

    /// Brings the index up to date with `doc` and returns what changed. `None`: the change may
    /// reach other rows, and the index must be built again.
    pub(crate) fn update(&mut self, doc: &LoroDoc, touched: &Touched) -> Option<Part> {
        if touched.unknown {
            return None;
        }
        let tree = &doc.get_tree(SCENE_TREE);
        let mut work = Work::default();
        let mut parents = HashSet::new();
        for &id in &touched.placed {
            parents.extend(self.seen.get(&id).map(|s| s.parent));
            if alive(tree, id) {
                parents.insert(parent_of(tree, id));
            }
        }
        for parent in parents {
            // A parent that is new or gone itself is handled with the one above it.
            if parent.is_none_or(|p| self.seen.contains_key(&p) && alive(tree, p)) {
                self.place_children(tree, parent, &mut work)?;
            }
        }
        self.remove_left(tree, &mut work)?;
        self.read_changed(tree, touched, &mut work)?;
        Some(self.part(tree, work))
    }

    /// Compares the children of `top` with the last projection. Those that came from elsewhere are
    /// placed with everything under them.
    fn place_children(
        &mut self,
        tree: &LoroTree,
        top: Option<TreeID>,
        work: &mut Work,
    ) -> Option<()> {
        let mut stack = vec![(top, false)];
        while let Some((parent, all)) = stack.pop() {
            let now = tree.children(parent).unwrap_or_default();
            let was = self.children.remove(&parent).unwrap_or_default();
            if !now.starts_with(&was) {
                let here: HashSet<TreeID> = now.iter().copied().collect();
                work.left
                    .extend(was.into_iter().filter(|c| !here.contains(c)));
            }
            for (i, &child) in now.iter().enumerate() {
                let position = i as i64;
                match self.seen.get_mut(&child) {
                    Some(s) if s.parent == parent && !all => {
                        if s.position != position {
                            s.position = position;
                            work.placed.insert(child);
                        }
                    }
                    _ => {
                        self.place(tree, child, parent, position, work)?;
                        stack.push((Some(child), true));
                    }
                }
            }
            if !now.is_empty() {
                self.children.insert(parent, now);
            }
        }
        Some(())
    }

    fn place(
        &mut self,
        tree: &LoroTree,
        id: TreeID,
        parent: Option<TreeID>,
        position: i64,
        work: &mut Work,
    ) -> Option<()> {
        let was = self.seen.get(&id).copied();
        let (kind, fit) = match was {
            Some(s) => (s.kind, s.fit),
            None => {
                let content = read_content(tree, id)?;
                if let Some(l) = &content.legacy_id {
                    if self.legacy_count.contains_key(l) {
                        return None;
                    }
                    self.legacy_count.insert(l.clone(), 1);
                    self.legacy.insert(id, l.clone());
                }
                let of = (content.kind, well_formed(&content));
                work.content.insert(id, content);
                of
            }
        };
        // Which repo document counts for a path depends on all of them.
        if kind == Some(SceneNodeKind::RepoDoc) {
            return None;
        }
        let seen = Seen {
            parent,
            kind,
            position,
            depth: parent.map_or(0, |p| self.seen[&p].depth + 1),
            fit,
            valid: self.valid_under(parent, kind, fit),
        };
        if was != Some(seen) {
            work.placed.insert(id);
        }
        if was.is_some_and(|s| s.valid != seen.valid) {
            work.flipped.insert(id);
        }
        self.seen.insert(id, seen);
        Some(())
    }

    fn valid_under(&self, parent: Option<TreeID>, kind: Option<SceneNodeKind>, fit: bool) -> bool {
        let above = parent.map(|p| &self.seen[&p]);
        fit && above.is_none_or(|p| p.valid)
            && kind.is_some_and(|k| k.allowed_under(above.and_then(|p| p.kind)))
    }

    /// Drops the nodes that left their parent and are not anywhere else.
    fn remove_left(&mut self, tree: &LoroTree, work: &mut Work) -> Option<()> {
        let mut stack = std::mem::take(&mut work.left);
        while let Some(id) = stack.pop() {
            if alive(tree, id) {
                continue;
            }
            let Some(seen) = self.seen.remove(&id) else {
                continue;
            };
            if seen.kind == Some(SceneNodeKind::RepoDoc) {
                return None;
            }
            if let Some(l) = self.legacy.remove(&id) {
                // Another node with the same id may count now.
                if self.legacy_count.remove(&l) != Some(1) {
                    return None;
                }
            }
            stack.extend(self.children.remove(&Some(id)).unwrap_or_default());
            work.gone.push(id);
        }
        Some(())
    }

    fn read_changed(&mut self, tree: &LoroTree, touched: &Touched, work: &mut Work) -> Option<()> {
        for &id in &touched.content {
            if work.content.contains_key(&id) {
                continue;
            }
            let Some(was) = self.seen.get(&id).copied() else {
                continue;
            };
            let content = read_content(tree, id)?;
            let legacy = self.legacy.get(&id);
            let repo = Some(SceneNodeKind::RepoDoc);
            if was.kind == repo
                || content.kind == repo
                || content.legacy_id.as_ref() != legacy
                || legacy.is_some_and(|l| self.legacy_count.get(l) != Some(&1))
            {
                return None;
            }
            let fit = well_formed(&content);
            if (was.kind, was.fit) != (content.kind, fit) {
                let seen = self.seen.get_mut(&id)?;
                (seen.kind, seen.fit) = (content.kind, fit);
                self.validate(id, work);
            }
            work.content.insert(id, content);
        }
        Some(())
    }

    /// Works out again whether `top` and the nodes under it are valid.
    fn validate(&mut self, top: TreeID, work: &mut Work) {
        let mut stack = vec![top];
        while let Some(id) = stack.pop() {
            let was = self.seen[&id];
            let valid = self.valid_under(was.parent, was.kind, was.fit);
            if valid != was.valid {
                self.seen.get_mut(&id).expect("read above").valid = valid;
                work.placed.insert(id);
                work.flipped.insert(id);
            }
            if valid != was.valid || id == top {
                stack.extend(self.children.get(&Some(id)).into_iter().flatten());
            }
        }
    }

    fn part(&mut self, tree: &LoroTree, work: Work) -> Part {
        let mut part = Part::default();
        for id in work.gone {
            part.gone.push(id.to_string());
            self.set_links(id, Links::new(), &mut part.targets);
        }
        for id in work.flipped.iter().chain(work.content.keys()) {
            let links = if !self.seen[id].valid {
                Links::new()
            } else if let Some(content) = work.content.get(id) {
                links_of(&content.text)
            } else {
                read_content(tree, *id).map_or_else(Links::new, |c| links_of(&c.text))
            };
            if self.set_links(*id, links.clone(), &mut part.targets) {
                part.links.push((id.to_string(), links));
            }
        }
        for id in &work.placed {
            if !work.content.contains_key(id) {
                let s = self.seen[id];
                part.places.push(Place {
                    node_id: id.to_string(),
                    parent_id: s.parent.map(|p| p.to_string()),
                    position: s.position,
                    depth: s.depth,
                    valid: s.valid,
                });
            }
        }
        part.rows = work
            .content
            .into_iter()
            .map(|(id, content)| content.into_row(id, &self.seen[&id]))
            .collect();
        part
    }

    /// Replaces the links of `id` and collects the targets this changed. False when they are the
    /// same.
    fn set_links(&mut self, id: TreeID, links: Links, targets: &mut HashSet<String>) -> bool {
        let was = self.links.get(&id);
        if was.map_or(links.is_empty(), |was| *was == links) {
            return false;
        }
        let source = id.to_string();
        for (kind, target) in self.links.remove(&id).unwrap_or_default() {
            if let Some(sources) = self.back.get_mut(&target) {
                sources.remove(&(source.clone(), kind));
                if sources.is_empty() {
                    self.back.remove(&target);
                }
            }
            targets.insert(target);
        }
        for (kind, target) in &links {
            self.back
                .entry(target.clone())
                .or_default()
                .insert((source.clone(), *kind));
            targets.insert(target.clone());
        }
        if !links.is_empty() {
            self.links.insert(id, links);
        }
        true
    }

    /// Writes the entries of the backlinks map that a write may have changed.
    pub(crate) fn write_backlinks(
        &self,
        doc: &LoroDoc,
        part: &Part,
        touched: &Touched,
    ) -> Result<(), SceneError> {
        self.write_entries(doc, part.targets.union(&touched.backlinks))
    }

    pub(crate) fn write_all_backlinks(&self, doc: &LoroDoc) -> Result<(), SceneError> {
        let mut keys: BTreeSet<String> = self.back.keys().cloned().collect();
        doc.get_map(BACKLINKS).for_each(|k, _| {
            keys.insert(k.to_owned());
        });
        self.write_entries(doc, &keys)
    }

    fn write_entries<'a>(
        &self,
        doc: &LoroDoc,
        keys: impl IntoIterator<Item = &'a String>,
    ) -> Result<(), SceneError> {
        let map = doc.get_map(BACKLINKS);
        for key in keys {
            let Some(sources) = self.back.get(key) else {
                if map.get(key).is_some() {
                    map.delete(key).map_err(storage)?;
                }
                continue;
            };
            let want = Value::Array(
                sources
                    .iter()
                    .map(|(source, kind)| json!({"source": source, "kind": kind.as_str()}))
                    .collect(),
            )
            .to_string();
            let same = matches!(
                map.get(key),
                Some(ValueOrContainer::Value(LoroValue::String(s))) if **s == *want
            );
            if !same {
                map.insert(key, want).map_err(storage)?;
            }
        }
        Ok(())
    }
}
