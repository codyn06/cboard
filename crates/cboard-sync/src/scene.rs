//! The scene layer inside a project's Loro document: a `scene` tree of human-editable nodes,
//! a `tokens` map (design tokens by mode) and a `backlinks` map derived from link tokens.
//!
//! Loro is the source of truth for the scene. Everything here is pure over a `LoroDoc`:
//! applying validated operations, deriving backlinks, building the SQLite projection rows,
//! and importing legacy whiteboards and journal entries. Persistence lives in `scene_store`.

mod components;
pub(crate) mod index;
#[cfg(test)]
mod index_tests;

use cboard_core::component::{is_override_key, MAX_OVERRIDE_KEY};
use cboard_core::repo_path;
use cboard_core::scene::{
    check_block_level, check_mark_value, check_notebook_meta, check_page_meta, parse_links,
    valid_journal_day, valid_node_id, LinkKind, RichBlockKind, SceneError, SceneNodeKind, SceneOp,
    MAX_OPS_PER_CALL, PROTECTED_META, TEXT_MARKS,
};
use loro::{
    Container, ExpandType, LoroDoc, LoroMap, LoroText, LoroTree, LoroValue, StyleConfig,
    StyleConfigMap, TreeID, TreeParentId, ValueOrContainer,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasherDefault, DefaultHasher};

pub(crate) mod layout;
pub mod portable;
mod styles;
use index::{Index, Seen};
pub use styles::styles_of;

pub const SCENE_TREE: &str = "scene";
pub const TOKENS: &str = "tokens";
pub const BACKLINKS: &str = "backlinks";

/// Per-document settings every peer must apply identically before editing the scene.
pub fn prepare_doc(doc: &LoroDoc) {
    let mut styles = StyleConfigMap::new();
    for key in TEXT_MARKS {
        let expand = if matches!(key, "link" | "cite") {
            ExpandType::None
        } else {
            ExpandType::After
        };
        styles.insert(key.into(), StyleConfig { expand });
    }
    doc.config_text_style(styles);
    doc.get_tree(SCENE_TREE).enable_fractional_index(0);
}

/// Whether every root container is one a scene document uses. A foreign document (such as a
/// pre-scene relay room's maps) fails this, so its updates are never merged into a scene.
pub fn only_scene_roots(doc: &LoroDoc) -> bool {
    // get_value() is Loro's shallow document value: one container id per root, so this costs
    // O(root containers), not O(document) (loro 1.20 DocState::get_value).
    match doc.get_value() {
        LoroValue::Map(roots) => roots
            .keys()
            .all(|k| matches!(k.as_str(), SCENE_TREE | TOKENS | BACKLINKS)),
        _ => false,
    }
}

fn storage(e: impl std::fmt::Debug) -> SceneError {
    SceneError::Storage(format!("{e:?}"))
}

/// JSON -> Loro value (numbers that fit i64 stay integers).
pub fn json_to_loro(v: &Value) -> LoroValue {
    match v {
        Value::Null => LoroValue::Null,
        Value::Bool(b) => LoroValue::from(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => LoroValue::from(i),
            None => LoroValue::from(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => LoroValue::from(s.as_str()),
        Value::Array(a) => LoroValue::from(a.iter().map(json_to_loro).collect::<Vec<_>>()),
        // A fixed-key hasher and sorted insertion keep the encoded bytes deterministic, so a
        // fixed peer id reproduces identical updates (legacy import idempotence across peers).
        Value::Object(o) => {
            let mut map: HashMap<String, LoroValue, BuildHasherDefault<DefaultHasher>> =
                HashMap::default();
            let sorted: BTreeMap<&String, &Value> = o.iter().collect();
            for (k, v) in sorted {
                map.insert(k.clone(), json_to_loro(v));
            }
            LoroValue::from(map)
        }
    }
}

/// Loro value -> JSON (binary as an array of bytes; containers as their id).
pub fn loro_to_json(v: &LoroValue) -> Value {
    match v {
        LoroValue::Null => Value::Null,
        LoroValue::Bool(b) => Value::Bool(*b),
        LoroValue::Double(d) => json!(d),
        LoroValue::I64(i) => json!(i),
        LoroValue::String(s) => Value::String(s.to_string()),
        LoroValue::Binary(b) => json!(b.to_vec()),
        LoroValue::List(l) => Value::Array(l.iter().map(loro_to_json).collect()),
        LoroValue::Map(m) => {
            let sorted: BTreeMap<_, _> = m
                .iter()
                .map(|(k, v)| (k.clone(), loro_to_json(v)))
                .collect();
            Value::Object(sorted.into_iter().collect())
        }
        LoroValue::Container(id) => Value::String(id.to_string()),
    }
}

fn meta_str(meta: &LoroMap, key: &str) -> Option<String> {
    match meta.get(key) {
        Some(ValueOrContainer::Value(LoroValue::String(s))) => Some(s.to_string()),
        _ => None,
    }
}

fn meta_text(meta: &LoroMap) -> Option<LoroText> {
    match meta.get("text") {
        Some(ValueOrContainer::Container(Container::Text(t))) => Some(t),
        _ => None,
    }
}

/// Meta as JSON without the text container.
fn meta_json(meta: &LoroMap) -> Map<String, Value> {
    let mut out = BTreeMap::new();
    meta.for_each(|k, v| {
        if k == "text" {
            return;
        }
        if let ValueOrContainer::Value(v) = v {
            out.insert(k.to_owned(), loro_to_json(&v));
        }
    });
    out.into_iter().collect()
}

pub fn kind_of(tree: &LoroTree, id: TreeID) -> Option<SceneNodeKind> {
    let meta = tree.get_meta(id).ok()?;
    SceneNodeKind::parse(&meta_str(&meta, "kind")?)
}

fn alive(tree: &LoroTree, id: TreeID) -> bool {
    tree.contains(id) && !tree.is_node_deleted(&id).unwrap_or(true)
}

/// A node created by `apply_ops`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Created {
    pub client_id: Option<String>,
    pub node_id: String,
}

struct Ctx<'a> {
    tree: LoroTree,
    refs: HashMap<String, TreeID>,
    _doc: &'a LoroDoc,
}

impl Ctx<'_> {
    fn resolve(&self, r: &str) -> Result<TreeID, SceneError> {
        if let Some(name) = r.strip_prefix('$') {
            return self
                .refs
                .get(name)
                .copied()
                .ok_or_else(|| SceneError::NodeNotFound(r.to_owned()));
        }
        if !valid_node_id(r) {
            return Err(SceneError::MalformedId(r.to_owned()));
        }
        let id = TreeID::try_from(r).map_err(|_| SceneError::MalformedId(r.to_owned()))?;
        if !alive(&self.tree, id) {
            return Err(SceneError::NodeNotFound(r.to_owned()));
        }
        Ok(id)
    }

    fn parent_kind(&self, parent: Option<TreeID>) -> Result<Option<SceneNodeKind>, SceneError> {
        match parent {
            None => Ok(None),
            Some(p) => kind_of(&self.tree, p)
                .map(Some)
                .ok_or_else(|| SceneError::InvalidParent {
                    child: "node".into(),
                    parent: p.to_string(),
                }),
        }
    }

    fn text_of(&self, id: TreeID, r: &str) -> Result<LoroText, SceneError> {
        let meta = self.tree.get_meta(id).map_err(storage)?;
        meta_text(&meta).ok_or_else(|| SceneError::NotText(r.to_owned()))
    }
}

fn check_placement(
    kind: SceneNodeKind,
    parent_kind: Option<SceneNodeKind>,
) -> Result<(), SceneError> {
    if kind.allowed_under(parent_kind) {
        Ok(())
    } else {
        Err(SceneError::InvalidParent {
            child: kind.as_str().into(),
            parent: parent_kind.map_or("the scene root", |k| k.as_str()).into(),
        })
    }
}

fn check_meta(kind: SceneNodeKind, meta: &Map<String, Value>) -> Result<(), SceneError> {
    if kind == SceneNodeKind::JournalDay {
        let date = meta.get("date").and_then(Value::as_str).unwrap_or("");
        if !valid_journal_day(date) {
            return Err(SceneError::InvalidJournalDay(date.to_owned()));
        }
    }
    if kind == SceneNodeKind::SpatialCanvas {
        check_page_meta(meta)?;
    }
    if kind == SceneNodeKind::NotebookDoc {
        check_notebook_meta(meta)?;
    }
    if kind == SceneNodeKind::RichBlock {
        if let Some(b) = meta.get("block") {
            if b.as_str().and_then(RichBlockKind::parse).is_none() {
                return Err(SceneError::InvalidMeta {
                    key: "block".into(),
                    reason: "expected paragraph, heading, code, math, callout or list".into(),
                });
            }
        }
        if let Some(l) = meta.get("level") {
            check_block_level(l)?;
        }
    }
    Ok(())
}

/// Creates a node without the agent-facing protections (used by the legacy import, which sets
/// `legacy_id`). Callers validate placement first.
fn create_node(
    tree: &LoroTree,
    kind: SceneNodeKind,
    parent: Option<TreeID>,
    index: Option<usize>,
    meta: &Map<String, Value>,
    text: Option<&str>,
) -> Result<TreeID, SceneError> {
    let parent_id: TreeParentId = parent.into();
    let id = match index {
        Some(i) => {
            let n = tree.children_num(parent_id).unwrap_or(0);
            tree.create_at(parent_id, i.min(n)).map_err(storage)?
        }
        None => tree.create(parent_id).map_err(storage)?,
    };
    let m = tree.get_meta(id).map_err(storage)?;
    m.insert("kind", kind.as_str()).map_err(storage)?;
    for (k, v) in meta {
        m.insert(k, json_to_loro(v)).map_err(storage)?;
    }
    if kind.has_text() {
        let t = m
            .insert_container("text", LoroText::new())
            .map_err(storage)?;
        if let Some(s) = text {
            if !s.is_empty() {
                t.insert(0, s).map_err(storage)?;
            }
        }
    }
    Ok(id)
}

/// Applies a batch of operations to `doc` with the backlinks they change, and commits. On error the
/// doc may hold part of the batch.
pub fn apply_ops(doc: &LoroDoc, ops: &[SceneOp]) -> Result<Vec<Created>, SceneError> {
    let created = edit(doc, ops)?;
    update_backlinks(doc)?;
    doc.commit();
    Ok(created)
}

/// Applies a batch of operations to `doc` without the backlinks, which the store brings up to date.
/// On error the doc may hold part of the batch, and the store drops it.
pub(crate) fn edit(doc: &LoroDoc, ops: &[SceneOp]) -> Result<Vec<Created>, SceneError> {
    if ops.len() > MAX_OPS_PER_CALL {
        return Err(SceneError::TooManyOps(ops.len()));
    }
    let mut cx = Ctx {
        tree: doc.get_tree(SCENE_TREE),
        refs: HashMap::new(),
        _doc: doc,
    };
    let mut created = Vec::new();
    let mut styles = styles::Writer::default();
    // Nodes whose place or component this batch set, for the loop check.
    let mut placed = Vec::new();
    let mut touched = Vec::new();
    for op in ops {
        layout::note_parent(&cx.tree, op, &mut touched);
        match op {
            SceneOp::Create {
                kind,
                parent,
                index,
                client_id,
                meta,
                text,
            } => {
                if let Some(key) = meta.keys().find(|k| PROTECTED_META.contains(&k.as_str())) {
                    return Err(SceneError::ProtectedKey(key.clone()));
                }
                if *kind == SceneNodeKind::RepoDoc {
                    return Err(SceneError::ServerManaged(
                        client_id.clone().unwrap_or_else(|| kind.as_str().into()),
                    ));
                }
                let parent = parent.as_deref().map(|p| cx.resolve(p)).transpose()?;
                check_placement(*kind, cx.parent_kind(parent)?)?;
                check_meta(*kind, meta)?;
                if text.is_some() && !kind.has_text() {
                    return Err(SceneError::NotText(kind.as_str().into()));
                }
                if let Some(c) = client_id {
                    if cx.refs.contains_key(c) {
                        return Err(SceneError::DuplicateClientId(c.clone()));
                    }
                }
                let mut meta = meta.clone();
                for (key, value) in &mut meta {
                    *value = components::prepare(&cx, *kind, key, value)?;
                }
                let id = create_node(&cx.tree, *kind, parent, *index, &meta, text.as_deref())?;
                placed.push(id);
                for key in meta.keys() {
                    styles.touch(doc, id, key);
                }
                if let Some(c) = client_id {
                    cx.refs.insert(c.clone(), id);
                }
                created.push(Created {
                    client_id: client_id.clone(),
                    node_id: id.to_string(),
                });
            }
            SceneOp::Move {
                node,
                parent,
                index,
            } => {
                let id = cx.resolve(node)?;
                let kind =
                    kind_of(&cx.tree, id).ok_or_else(|| SceneError::NodeNotFound(node.clone()))?;
                if kind == SceneNodeKind::RepoDoc {
                    return Err(SceneError::ServerManaged(node.clone()));
                }
                let parent = parent.as_deref().map(|p| cx.resolve(p)).transpose()?;
                check_placement(kind, cx.parent_kind(parent)?)?;
                let invalid = || SceneError::InvalidParent {
                    child: node.clone(),
                    parent: parent.map_or("the scene root".into(), |p| p.to_string()),
                };
                let parent_id: TreeParentId = parent.into();
                match index {
                    Some(i) => {
                        let n = cx.tree.children_num(parent_id).unwrap_or(0);
                        let same_parent = cx.tree.parent(id) == Some(parent_id);
                        let max = if same_parent { n.saturating_sub(1) } else { n };
                        cx.tree
                            .mov_to(id, parent_id, (*i).min(max))
                            .map_err(|_| invalid())?
                    }
                    None => cx.tree.mov(id, parent_id).map_err(|_| invalid())?,
                }
                placed.push(id);
            }
            SceneOp::Delete { node } => {
                let id = cx.resolve(node)?;
                if kind_of(&cx.tree, id) == Some(SceneNodeKind::RepoDoc) {
                    return Err(SceneError::ServerManaged(node.clone()));
                }
                if components::keep_mains(&cx, id)? {
                    cx.tree.delete(id).map_err(storage)?;
                }
            }
            SceneOp::SetMeta { node, key, value } => {
                if PROTECTED_META.contains(&key.as_str()) {
                    return Err(SceneError::ProtectedKey(key.clone()));
                }
                let max = if is_override_key(key) {
                    MAX_OVERRIDE_KEY
                } else {
                    64
                };
                if key.is_empty() || key.len() > max {
                    return Err(SceneError::InvalidMeta {
                        key: key.clone(),
                        reason: "keys are 1 to 64 bytes".into(),
                    });
                }
                let id = cx.resolve(node)?;
                let kind =
                    kind_of(&cx.tree, id).ok_or_else(|| SceneError::NodeNotFound(node.clone()))?;
                if kind == SceneNodeKind::RepoDoc && key == "path" {
                    return Err(SceneError::ServerManaged(node.clone()));
                }
                let mut probe = Map::new();
                probe.insert(key.clone(), value.clone());
                if (kind == SceneNodeKind::JournalDay && key == "date")
                    || (kind == SceneNodeKind::RichBlock
                        && (key == "block" || key == "level")
                        && !(key == "level" && value.is_null()))
                    || (kind == SceneNodeKind::SpatialCanvas
                        && key == "template"
                        && !value.is_null())
                    || (kind == SceneNodeKind::NotebookDoc && key == "format" && !value.is_null())
                {
                    check_meta(kind, &probe)?;
                }
                let value = &components::prepare(&cx, kind, key, value)?;
                if key == "component" {
                    placed.push(id);
                }
                let meta = cx.tree.get_meta(id).map_err(storage)?;
                if value.is_null() {
                    meta.delete(key).map_err(storage)?;
                } else {
                    meta.insert(key, json_to_loro(value)).map_err(storage)?;
                }
                styles.touch(doc, id, key);
            }
            SceneOp::EditText {
                node,
                pos,
                delete,
                insert,
            } => {
                let id = cx.resolve(node)?;
                let t = cx.text_of(id, node)?;
                let len = t.len_unicode();
                let end = pos.checked_add(*delete);
                if *pos > len || end.is_none_or(|e| e > len) {
                    return Err(SceneError::InvalidRange(node.clone()));
                }
                t.splice(*pos, *delete, insert).map_err(storage)?;
            }
            SceneOp::Mark {
                node,
                start,
                end,
                key,
                value,
            } => {
                if !TEXT_MARKS.contains(&key.as_str()) {
                    return Err(SceneError::UnknownMark(key.clone()));
                }
                check_mark_value(key, value)?;
                let id = cx.resolve(node)?;
                let t = cx.text_of(id, node)?;
                if start >= end || *end > t.len_unicode() {
                    return Err(SceneError::InvalidRange(node.clone()));
                }
                t.mark(*start..*end, key, json_to_loro(value))
                    .map_err(storage)?;
            }
            SceneOp::SetStyle { name, value } => styles.set(doc, name, value)?,
            SceneOp::RenameStyle { name, to } => styles.rename(doc, name, to)?,
            SceneOp::DeleteStyle { name } => styles.delete(doc, name)?,
            SceneOp::ApplyStyle { node, slot, name } => {
                let id = cx.resolve(node)?;
                styles.apply(doc, id, node, *slot, name)?;
            }
        }
    }
    touched.extend(styles.finish(doc)?);
    components::refuse_loops(&cx, &placed)?;
    let made = created.iter().map(|c| c.node_id.as_str());
    let named = ops.iter().filter_map(|op| match op {
        SceneOp::Create { .. } | SceneOp::Mark { .. } => None,
        SceneOp::Move { node, .. }
        | SceneOp::Delete { node }
        | SceneOp::SetMeta { node, .. }
        | SceneOp::EditText { node, .. }
        | SceneOp::ApplyStyle { node, .. } => Some(node.as_str()),
        // The layers these resize are in `touched` already.
        SceneOp::SetStyle { .. } | SceneOp::RenameStyle { .. } | SceneOp::DeleteStyle { .. } => {
            None
        }
    });
    touched.extend(made.chain(named).filter_map(|r| cx.resolve(r).ok()));
    layout::apply(doc, &touched)?;
    Ok(created)
}

/// One row of the `scene_nodes` projection.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SceneRow {
    pub node_id: String,
    pub parent_id: Option<String>,
    pub kind: String,
    pub position: i64,
    pub depth: i64,
    pub title: String,
    pub text: String,
    pub meta: Value,
    pub legacy_id: Option<String>,
    pub valid: bool,
}

/// One row of the `scene_links` projection (target layer is resolved by the store).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct LinkRow {
    pub source: String,
    pub kind: LinkKind,
    pub target: String,
}

fn title_for(kind: SceneNodeKind, meta: &Map<String, Value>, text: &str) -> String {
    let from_meta = meta
        .get("title")
        .or_else(|| meta.get("name"))
        .or_else(|| {
            (kind == SceneNodeKind::JournalDay)
                .then(|| meta.get("date"))
                .flatten()
        })
        .or_else(|| {
            (kind == SceneNodeKind::RepoDoc)
                .then(|| meta.get("path"))
                .flatten()
        })
        .and_then(Value::as_str);
    let raw = from_meta.unwrap_or_else(|| text.lines().next().unwrap_or(""));
    raw.chars().take(200).collect()
}

/// The one valid `RepoDoc` per path: among live root `RepoDoc` nodes whose `path` passes
/// [`repo_path::parse`], the lowest `(peer, counter)`: deterministic across peers, though not creation
/// order (peer ids are random). Nested or bad-path nodes never win, so a malformed peer node
/// cannot hide the valid one.
pub fn repo_doc_winners(tree: &LoroTree) -> HashMap<String, TreeID> {
    let mut winners: HashMap<String, TreeID> = HashMap::new();
    for id in tree.roots() {
        if !alive(tree, id) || kind_of(tree, id) != Some(SceneNodeKind::RepoDoc) {
            continue;
        }
        let Some(path) = tree.get_meta(id).ok().and_then(|m| meta_str(&m, "path")) else {
            continue;
        };
        if repo_path::parse(&path).is_err() {
            continue;
        }
        let e = winners.entry(path).or_insert(id);
        if (id.peer, id.counter) < (e.peer, e.counter) {
            *e = id;
        }
    }
    winners
}

/// The valid `RepoDoc` for the canonical `path`, created as a new root when there is none.
/// Returns its node id and whether it was created. Uncommitted when found (nothing changed).
pub fn ensure_repo_doc(doc: &LoroDoc, path: &str) -> Result<(String, bool), SceneError> {
    repo_path::parse(path).map_err(|reason| SceneError::InvalidMeta {
        key: "path".into(),
        reason: reason.into(),
    })?;
    let tree = doc.get_tree(SCENE_TREE);
    if let Some(id) = repo_doc_winners(&tree).get(path) {
        return Ok((id.to_string(), false));
    }
    let mut meta = Map::new();
    meta.insert("path".into(), json!(path));
    let id = create_node(&tree, SceneNodeKind::RepoDoc, None, None, &meta, None)?;
    doc.commit();
    Ok((id.to_string(), true))
}

/// Links of one node, sorted, each once.
type Links = Vec<(LinkKind, String)>;

fn links_of(text: &str) -> Links {
    let mut links: Links = parse_links(text)
        .into_iter()
        .map(|l| (l.kind, l.target))
        .collect();
    links.sort();
    links.dedup();
    links
}

/// A node as the document holds it, without its place.
struct Content {
    kind_str: String,
    kind: Option<SceneNodeKind>,
    meta: Map<String, Value>,
    text: String,
    legacy_id: Option<String>,
}

fn read_content(tree: &LoroTree, id: TreeID) -> Option<Content> {
    let m = tree.get_meta(id).ok()?;
    let kind_str = meta_str(&m, "kind").unwrap_or_default();
    Some(Content {
        kind: SceneNodeKind::parse(&kind_str),
        kind_str,
        meta: meta_json(&m),
        text: meta_text(&m).map(|t| t.to_string()).unwrap_or_default(),
        legacy_id: meta_str(&m, "legacy_id"),
    })
}

impl Content {
    fn into_row(self, id: TreeID, seen: &Seen) -> SceneRow {
        SceneRow {
            node_id: id.to_string(),
            parent_id: seen.parent.map(|p| p.to_string()),
            kind: self.kind_str,
            position: seen.position,
            depth: seen.depth,
            title: self
                .kind
                .map(|k| title_for(k, &self.meta, &self.text))
                .unwrap_or_default(),
            text: self.text,
            meta: Value::Object(self.meta),
            legacy_id: self.legacy_id,
            valid: seen.valid,
        }
    }
}

/// Whether the node has a known kind and the meta that kind needs.
fn well_formed(content: &Content) -> bool {
    content.kind.is_some_and(|k| {
        k != SceneNodeKind::JournalDay
            || content
                .meta
                .get("date")
                .and_then(Value::as_str)
                .is_some_and(valid_journal_day)
    })
}

/// One node of the projection.
struct Walked {
    id: TreeID,
    seen: Seen,
    row: SceneRow,
    links: Links,
}

/// Every live node in tree order. A node is valid when its kind is known, it may sit under its
/// parent, its parent is valid, and it is the oldest node carrying its `legacy_id` (two independent
/// legacy imports merged).
fn walk(doc: &LoroDoc) -> Vec<Walked> {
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
    let mut out: Vec<Walked> = Vec::new();
    // (node, index of its parent in `out`, position)
    let mut stack: Vec<(TreeID, Option<usize>, i64)> = Vec::new();
    for (i, r) in tree.roots().iter().enumerate().rev() {
        stack.push((*r, None, i as i64));
    }
    while let Some((id, parent, position)) = stack.pop() {
        let Some(content) = read_content(&tree, id) else {
            continue;
        };
        let above = parent.map(|p| (out[p].id, out[p].seen));
        let unique = content
            .legacy_id
            .as_ref()
            .is_none_or(|l| winners.get(l) == Some(&id));
        let counts = content.kind != Some(SceneNodeKind::RepoDoc)
            || content
                .meta
                .get("path")
                .and_then(Value::as_str)
                .and_then(|p| repo_docs.get(p))
                == Some(&id);
        let fit = unique && counts && well_formed(&content);
        let seen = Seen {
            parent: above.map(|(p, _)| p),
            kind: content.kind,
            position,
            depth: above.map_or(0, |(_, s)| s.depth + 1),
            fit,
            valid: fit
                && above.is_none_or(|(_, s)| s.valid)
                && content
                    .kind
                    .is_some_and(|k| k.allowed_under(above.and_then(|(_, s)| s.kind))),
        };
        let links = if seen.valid {
            links_of(&content.text)
        } else {
            Links::new()
        };
        let at = out.len();
        for (i, c) in tree
            .children(id)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .rev()
        {
            stack.push((*c, Some(at), i as i64));
        }
        out.push(Walked {
            id,
            seen,
            row: content.into_row(id, &seen),
            links,
        });
    }
    out
}

/// Projection of the whole scene: every live node in tree order, plus the links of valid nodes.
pub fn project(doc: &LoroDoc) -> (Vec<SceneRow>, Vec<LinkRow>) {
    let (_, rows, links) = Index::build(doc);
    (rows, links)
}

/// Rewrites the `backlinks` map from the links of valid nodes: key = link target, value = JSON
/// array of `{source, kind}` sorted. Never edited directly; every write and import brings it up to
/// date.
pub fn update_backlinks(doc: &LoroDoc) -> Result<(), SceneError> {
    Index::build(doc).0.write_all_backlinks(doc)
}

/// Backlinks of one target as stored in the `backlinks` map.
pub fn backlinks_of(doc: &LoroDoc, target: &str) -> Vec<Value> {
    meta_str(&doc.get_map(BACKLINKS), target)
        .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
        .unwrap_or_default()
}

/// Full JSON of one node: kind, parent, meta, text and rich-text delta, children ids.
pub fn node_json(doc: &LoroDoc, node: &str) -> Result<Value, SceneError> {
    if !valid_node_id(node) {
        return Err(SceneError::MalformedId(node.to_owned()));
    }
    let tree = doc.get_tree(SCENE_TREE);
    let id = TreeID::try_from(node).map_err(|_| SceneError::MalformedId(node.to_owned()))?;
    if !alive(&tree, id) {
        return Err(SceneError::NodeNotFound(node.to_owned()));
    }
    let m = tree.get_meta(id).map_err(storage)?;
    let text = meta_text(&m);
    let parent = match tree.parent(id) {
        Some(TreeParentId::Node(p)) => Some(p.to_string()),
        _ => None,
    };
    Ok(json!({
        "id": node,
        "kind": meta_str(&m, "kind"),
        "parent": parent,
        "meta": Value::Object(meta_json(&m)),
        "text": text.as_ref().map(|t| t.to_string()),
        "richtext": text.as_ref().map(|t| loro_to_json(&t.get_richtext_value())),
        "children": tree.children(id).unwrap_or_default().iter().map(|c| c.to_string()).collect::<Vec<_>>(),
        "backlinks": backlinks_of(doc, node),
    }))
}

/// The rich-text delta of each live text node in `ids` (others are left out), for the app's
/// editor: the projection keeps plain text only.
pub fn richtext_of(doc: &LoroDoc, ids: &[String]) -> HashMap<String, Value> {
    let tree = doc.get_tree(SCENE_TREE);
    ids.iter()
        .filter_map(|node| {
            let id = TreeID::try_from(node.as_str()).ok()?;
            if !alive(&tree, id) {
                return None;
            }
            let text = meta_text(&tree.get_meta(id).ok()?)?;
            Some((node.clone(), loro_to_json(&text.get_richtext_value())))
        })
        .collect()
}

/// Design tokens: `{mode: {name: value}}` with `{"$alias": "other.name"}` values resolved
/// within the same mode (falling back to the `default` mode); cycles resolve to null.
pub fn design_tokens(doc: &LoroDoc) -> Value {
    let raw = loro_to_json(&doc.get_map(TOKENS).get_deep_value());
    let Value::Object(modes) = raw else {
        return json!({});
    };
    let lookup = |mode: &str, name: &str| -> Option<Value> {
        modes
            .get(mode)
            .and_then(|m| m.get(name))
            .or_else(|| modes.get("default").and_then(|m| m.get(name)))
            .cloned()
    };
    let mut out = Map::new();
    for (mode, tokens) in &modes {
        let Value::Object(tokens) = tokens else {
            continue;
        };
        let mut resolved = Map::new();
        for name in tokens.keys() {
            let mut seen = HashSet::new();
            let mut cur = lookup(mode, name);
            let mut at = name.clone();
            while let Some(Value::Object(o)) = &cur {
                let Some(next) = o.get("$alias").and_then(Value::as_str) else {
                    break;
                };
                if !seen.insert(at.clone()) {
                    cur = None;
                    break;
                }
                at = next.to_owned();
                cur = lookup(mode, next);
            }
            resolved.insert(
                name.clone(),
                json!({"value": cur.unwrap_or(Value::Null), "raw": tokens[name].clone()}),
            );
        }
        out.insert(mode.clone(), Value::Object(resolved));
    }
    Value::Object(out)
}

// ───────────────────────── legacy import ─────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyElement {
    pub element_id: String,
    /// Raw JSON text of the element (kept verbatim; malformed text is preserved as a string).
    pub data: String,
    pub index: Option<String>,
    pub author_kind: String,
    pub author_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyBoard {
    pub id: String,
    pub name: String,
    pub surface: String,
    pub archived: bool,
    pub created_at: String,
    /// Live (not deleted) elements; deleted ones stay only in the legacy table.
    pub elements: Vec<LegacyElement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyJournalEntry {
    pub id: String,
    pub journal: String,
    pub author_kind: String,
    pub author_id: String,
    pub kind: String,
    pub title: String,
    pub body_md: String,
    pub tags: String,
    pub done_at: Option<String>,
    pub archived_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

pub fn legacy_board_key(id: &str) -> String {
    format!("whiteboard:{id}")
}
pub fn legacy_element_key(board: &str, element: &str) -> String {
    format!("whiteboard_element:{board}/{element}")
}
pub fn legacy_journal_key(id: &str) -> String {
    format!("journal:{id}")
}

/// The legacy ids the scene has had so far. `None` stands for a node that was deleted: its older row
/// is still there, and must not bring it back.
fn legacy_ids(doc: &LoroDoc) -> HashMap<String, Option<TreeID>> {
    let tree = doc.get_tree(SCENE_TREE);
    let mut out = HashMap::new();
    for id in tree.nodes() {
        let alive = alive(&tree, id);
        let meta = doc.get_map(id.associated_meta_container());
        if let Some(l) = meta_str(&meta, "legacy_id") {
            let known = out.entry(l).or_insert(None);
            if alive && known.is_none() {
                *known = Some(id);
            }
        }
    }
    out
}

fn element_kind(data: &Value) -> SceneNodeKind {
    match data.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => SceneNodeKind::TextNode,
        "image" => SceneNodeKind::ImageNode,
        "frame" | "magicframe" => SceneNodeKind::Frame,
        "rectangle" | "ellipse" | "diamond" | "line" | "arrow" | "freedraw" => {
            SceneNodeKind::VectorPath
        }
        _ => SceneNodeKind::Group,
    }
}

/// Adds every legacy board, element and journal entry whose legacy id is not yet in the scene.
/// Deterministic for a given doc state and input (sorted inputs, no clocks, no randomness), so a
/// fixed peer id reproduces byte-identical updates. Returns the number of nodes created.
pub fn add_legacy(
    doc: &LoroDoc,
    boards: &[LegacyBoard],
    journal: &[LegacyJournalEntry],
) -> Result<usize, SceneError> {
    let tree = doc.get_tree(SCENE_TREE);
    let mut known = legacy_ids(doc);
    let mut added = 0usize;

    let mut boards: Vec<&LegacyBoard> = boards.iter().collect();
    boards.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
    for b in boards {
        let key = legacy_board_key(&b.id);
        let canvas = match known.get(&key) {
            Some(Some(id)) => *id,
            Some(None) => continue,
            None => {
                let mut meta = Map::new();
                meta.insert("legacy_id".into(), json!(key));
                meta.insert("title".into(), json!(b.name));
                meta.insert("surface".into(), json!(b.surface));
                meta.insert("archived".into(), json!(b.archived));
                meta.insert("created_at".into(), json!(b.created_at));
                let id = create_node(&tree, SceneNodeKind::SpatialCanvas, None, None, &meta, None)?;
                known.insert(key, Some(id));
                added += 1;
                id
            }
        };
        let mut elements: Vec<&LegacyElement> = b.elements.iter().collect();
        elements.sort_by(|x, y| (&x.index, &x.element_id).cmp(&(&y.index, &y.element_id)));
        for e in elements {
            let key = legacy_element_key(&b.id, &e.element_id);
            if known.contains_key(&key) {
                continue;
            }
            let parsed = serde_json::from_str::<Value>(&e.data).ok();
            let kind = parsed.as_ref().map_or(SceneNodeKind::Group, element_kind);
            let mut meta = Map::new();
            meta.insert("legacy_id".into(), json!(key));
            meta.insert("author_kind".into(), json!(e.author_kind));
            meta.insert("author_id".into(), json!(e.author_id));
            if let Some(i) = &e.index {
                meta.insert("legacy_index".into(), json!(i));
            }
            match &parsed {
                Some(v) => {
                    for k in ["x", "y", "width", "height", "angle"] {
                        if let Some(n) = v.get(k).filter(|n| n.is_number()) {
                            meta.insert(k.into(), n.clone());
                        }
                    }
                    if let Some(f) = v.get("fileId").and_then(Value::as_str) {
                        meta.insert("asset".into(), json!(f));
                    }
                    meta.insert("legacy_element".into(), v.clone());
                }
                None => {
                    meta.insert("legacy_raw".into(), json!(e.data));
                }
            }
            let text = parsed
                .as_ref()
                .filter(|_| kind == SceneNodeKind::TextNode)
                .and_then(|v| v.get("text").and_then(Value::as_str));
            let id = create_node(&tree, kind, Some(canvas), None, &meta, text)?;
            known.insert(key, Some(id));
            added += 1;
        }
    }

    let mut entries: Vec<&LegacyJournalEntry> = journal.iter().collect();
    entries.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
    // Existing days by date (human-made or imported).
    let mut days: HashMap<String, TreeID> = HashMap::new();
    for r in tree.roots() {
        if kind_of(&tree, r) == Some(SceneNodeKind::JournalDay) {
            if let Some(d) = tree.get_meta(r).ok().and_then(|m| meta_str(&m, "date")) {
                days.entry(d).or_insert(r);
            }
        }
    }
    for e in entries {
        let key = legacy_journal_key(&e.id);
        if known.contains_key(&key) {
            continue;
        }
        let date = e
            .created_at
            .get(0..10)
            .filter(|d| valid_journal_day(d))
            .unwrap_or("1970-01-01")
            .to_owned();
        let day = match days.get(&date) {
            Some(d) => *d,
            None => {
                let mut meta = Map::new();
                meta.insert("date".into(), json!(date));
                let id = create_node(&tree, SceneNodeKind::JournalDay, None, None, &meta, None)?;
                days.insert(date.clone(), id);
                added += 1;
                id
            }
        };
        let tags = serde_json::from_str::<Value>(&e.tags).unwrap_or_else(|_| json!(e.tags));
        let meta: Map<String, Value> = [
            ("legacy_id", json!(key)),
            ("title", json!(e.title)),
            ("journal", json!(e.journal)),
            ("entry_kind", json!(e.kind)),
            ("author_kind", json!(e.author_kind)),
            ("author_id", json!(e.author_id)),
            ("tags", tags),
            ("done_at", json!(e.done_at)),
            ("archived_at", json!(e.archived_at)),
            ("created_at", json!(e.created_at)),
            ("updated_at", json!(e.updated_at)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        let id = create_node(
            &tree,
            SceneNodeKind::JournalEntry,
            Some(day),
            None,
            &meta,
            Some(&e.body_md),
        )?;
        known.insert(key, Some(id));
        added += 1;
    }
    if added > 0 {
        update_backlinks(doc)?;
        doc.commit();
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(peer: u64) -> LoroDoc {
        let d = LoroDoc::new();
        d.set_peer_id(peer).unwrap();
        prepare_doc(&d);
        d
    }

    fn ops(json: &str) -> Vec<SceneOp> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn spike_tree_text_marks_round_trip_through_export_import() {
        let a = doc(1);
        let created = apply_ops(
            &a,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","client_id":"n","meta":{"title":"N"}},
                     {"op":"create","kind":"RichBlock","parent":"$n","client_id":"b","meta":{"block":"paragraph"},"text":"hello world"},
                     {"op":"mark","node":"$b","start":0,"end":5,"key":"bold","value":true}]"#),
        )
        .unwrap();
        assert_eq!(created.len(), 2);
        let bytes = a.export(loro::ExportMode::Snapshot).unwrap();
        let b = doc(2);
        b.import(&bytes).unwrap();
        let block = &created[1].node_id;
        let n = node_json(&b, block).unwrap();
        assert_eq!(n["text"], "hello world");
        assert_eq!(n["kind"], "RichBlock");
        let delta = n["richtext"].to_string();
        assert!(delta.contains("bold"), "{delta}");
        let (rows, _) = project(&b);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.valid));
    }

    #[test]
    fn page_templates_are_validated_on_create_and_set_meta() {
        let d = doc(1);
        let c = apply_ops(
            &d,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","client_id":"n"},
                     {"op":"create","kind":"SpatialCanvas","parent":"$n","client_id":"p","meta":{"template":"ruled","w":816,"h":1056}}]"#),
        )
        .unwrap();
        let page = c[1].node_id.clone();
        let code = |json: String| apply_ops(&d, &ops(&json)).unwrap_err().code();
        assert_eq!(
            code(r#"[{"op":"create","kind":"SpatialCanvas","meta":{"template":"lined"}}]"#.into()),
            "INVALID_META"
        );
        assert_eq!(
            code(format!(
                r#"[{{"op":"set_meta","node":"{page}","key":"template","value":"lined"}}]"#
            )),
            "INVALID_META"
        );
        apply_ops(
            &d,
            &ops(&format!(
                r#"[{{"op":"set_meta","node":"{page}","key":"template","value":"doc"}}]"#
            )),
        )
        .unwrap();
        assert_eq!(node_json(&d, &page).unwrap()["meta"]["template"], "doc");
        // Removing the key is allowed (the default template applies).
        apply_ops(
            &d,
            &ops(&format!(
                r#"[{{"op":"set_meta","node":"{page}","key":"template","value":null}}]"#
            )),
        )
        .unwrap();
    }

    #[test]
    fn notebook_format_is_validated_and_page_ops_cannot_flip_it() {
        let d = doc(1);
        let c = apply_ops(
            &d,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","client_id":"n","meta":{"format":"notebook"}},
                     {"op":"create","kind":"SpatialCanvas","parent":"$n","client_id":"p","meta":{"template":"ruled"}}]"#),
        )
        .unwrap();
        let (nb, page) = (c[0].node_id.clone(), c[1].node_id.clone());
        let code = |json: String| apply_ops(&d, &ops(&json)).unwrap_err().code();
        assert_eq!(
            code(r#"[{"op":"create","kind":"NotebookDoc","meta":{"format":"journal"}}]"#.into()),
            "INVALID_META"
        );
        assert_eq!(
            code(format!(
                r#"[{{"op":"set_meta","node":"{nb}","key":"format","value":"Doc"}}]"#
            )),
            "INVALID_META"
        );
        // A doc-template page inserted first, and a reorder, leave the notebook's format alone.
        apply_ops(
            &d,
            &ops(&format!(
                r#"[{{"op":"create","kind":"SpatialCanvas","parent":"{nb}","index":0,"meta":{{"template":"doc"}}}},
                    {{"op":"move","node":"{page}","parent":"{nb}","index":0}}]"#
            )),
        )
        .unwrap();
        assert_eq!(node_json(&d, &nb).unwrap()["meta"]["format"], "notebook");
    }

    #[test]
    fn heading_level_is_validated_on_create_and_set_meta() {
        let d = doc(1);
        let c = apply_ops(
            &d,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","client_id":"n"},
                     {"op":"create","kind":"SpatialCanvas","parent":"$n","client_id":"p","meta":{"template":"doc"}},
                     {"op":"create","kind":"RichBlock","parent":"$p","meta":{"block":"heading","level":2},"text":"H"}]"#),
        )
        .unwrap();
        let block = c[2].node_id.clone();
        let code = |json: String| apply_ops(&d, &ops(&json)).unwrap_err().code();
        assert_eq!(
            code(format!(
                r#"[{{"op":"set_meta","node":"{block}","key":"level","value":4}}]"#
            )),
            "INVALID_META"
        );
        assert_eq!(
            code(format!(
                r#"[{{"op":"set_meta","node":"{block}","key":"level","value":"2"}}]"#
            )),
            "INVALID_META"
        );
        // null removes the key (back to a paragraph), also when it was never set.
        for _ in 0..2 {
            apply_ops(
                &d,
                &ops(&format!(
                    r#"[{{"op":"set_meta","node":"{block}","key":"level","value":null}}]"#
                )),
            )
            .unwrap();
        }
    }

    #[test]
    fn split_and_merge_op_sequences_keep_text_and_marks() {
        use cboard_core::notes::{merge_block_ops, spans_from_delta, split_block_ops};
        let d = doc(1);
        let c = apply_ops(
            &d,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","client_id":"n"},
                     {"op":"create","kind":"SpatialCanvas","parent":"$n","client_id":"p","meta":{"template":"doc"}},
                     {"op":"create","kind":"RichBlock","parent":"$p","client_id":"b","meta":{"block":"heading"},"text":"Hi 😀 bold"},
                     {"op":"mark","node":"$b","start":5,"end":9,"key":"bold","value":true}]"#),
        )
        .unwrap();
        let (page, b) = (c[1].node_id.clone(), c[2].node_id.clone());
        let spans = |id: &str| spans_from_delta(&node_json(&d, id).unwrap()["richtext"]);
        // Enter after the emoji: "Hi 😀" stays, " bold" (bold on "bold") moves to a new paragraph.
        let created = apply_ops(
            &d,
            &split_block_ops(
                &b,
                &page,
                0,
                Some(RichBlockKind::Heading),
                &spans(&b),
                4,
                "s",
            ),
        )
        .unwrap();
        let nb = created[0].node_id.clone();
        assert_eq!(node_json(&d, &b).unwrap()["text"], "Hi \u{1F600}");
        let moved = node_json(&d, &nb).unwrap();
        assert_eq!(moved["text"], " bold");
        assert_eq!(moved["meta"]["block"], "paragraph");
        assert_eq!(
            moved["richtext"],
            json!([{"insert": " "}, {"insert": "bold", "attributes": {"bold": true}}])
        );
        let children = node_json(&d, &page).unwrap()["children"].clone();
        assert_eq!(
            children,
            json!([b, nb]),
            "the new block follows the split one"
        );
        // Backspace at the start of the new block merges it back; the boundary is not bolded.
        apply_ops(&d, &merge_block_ops(&b, &spans(&b), &nb, &spans(&nb))).unwrap();
        let merged = node_json(&d, &b).unwrap();
        assert_eq!(merged["text"], "Hi \u{1F600} bold");
        assert_eq!(
            merged["richtext"],
            json!([{"insert": "Hi \u{1F600} "}, {"insert": "bold", "attributes": {"bold": true}}])
        );
        assert!(node_json(&d, &nb).is_err(), "the merged block is gone");
        // Merging plain text after a bold ending clears the inherited bold.
        let c = apply_ops(
            &d,
            &ops(&format!(r#"[{{"op":"create","kind":"RichBlock","parent":"{page}","client_id":"x","text":"plain"}}]"#)),
        )
        .unwrap();
        let x = c[0].node_id.clone();
        apply_ops(&d, &merge_block_ops(&b, &spans(&b), &x, &spans(&x))).unwrap();
        assert_eq!(
            node_json(&d, &b).unwrap()["richtext"],
            json!([{"insert": "Hi \u{1F600} "}, {"insert": "bold", "attributes": {"bold": true}}, {"insert": "plain"}])
        );
        let rt = richtext_of(&d, &[b.clone(), "99@99".into(), page.clone()]);
        assert_eq!(rt.len(), 1, "only live text nodes");
        assert!(rt.contains_key(&b));
    }

    #[test]
    fn invalid_ops_are_rejected_with_codes() {
        let d = doc(1);
        let code = |json: &str| apply_ops(&d, &ops(json)).unwrap_err().code();
        assert_eq!(
            code(r#"[{"op":"create","kind":"JournalEntry"}]"#),
            "INVALID_PARENT"
        );
        assert_eq!(
            code(r#"[{"op":"create","kind":"JournalDay","meta":{"date":"2026-02-30"}}]"#),
            "INVALID_JOURNAL_DAY"
        );
        assert_eq!(
            code(r#"[{"op":"delete","node":"99@99"}]"#),
            "NODE_NOT_FOUND"
        );
        assert_eq!(code(r#"[{"op":"delete","node":"abc"}]"#), "MALFORMED_ID");
        assert_eq!(
            code(r#"[{"op":"delete","node":"$nope"}]"#),
            "NODE_NOT_FOUND"
        );
        assert_eq!(
            code(r#"[{"op":"create","kind":"NotebookDoc","meta":{"legacy_id":"x"}}]"#),
            "PROTECTED_KEY"
        );
        assert_eq!(
            code(r#"[{"op":"create","kind":"NotebookDoc","text":"x"}]"#),
            "NOT_TEXT"
        );
        assert_eq!(
            code(
                r#"[{"op":"create","kind":"NotebookDoc","client_id":"a"},{"op":"create","kind":"NotebookDoc","client_id":"a"}]"#
            ),
            "DUPLICATE_CLIENT_ID"
        );
        let many = vec![SceneOp::Delete { node: "1@1".into() }; MAX_OPS_PER_CALL + 1];
        assert_eq!(apply_ops(&d, &many).unwrap_err().code(), "TOO_MANY_OPS");
    }

    #[test]
    fn text_edits_and_ranges() {
        let d = doc(1);
        let c = apply_ops(&d, &ops(r#"[{"op":"create","kind":"NotebookDoc","client_id":"n"},{"op":"create","kind":"RichBlock","parent":"$n","text":"héllo"}]"#)).unwrap();
        let b = c[1].node_id.clone();
        apply_ops(
            &d,
            &[SceneOp::EditText {
                node: b.clone(),
                pos: 5,
                delete: 0,
                insert: " wörld".into(),
            }],
        )
        .unwrap();
        assert_eq!(node_json(&d, &b).unwrap()["text"], "héllo wörld");
        let bad = apply_ops(
            &d,
            &[SceneOp::EditText {
                node: b.clone(),
                pos: 20,
                delete: 0,
                insert: "x".into(),
            }],
        );
        assert_eq!(bad.unwrap_err().code(), "INVALID_RANGE");
        let bad = apply_ops(
            &d,
            &[SceneOp::EditText {
                node: b.clone(),
                pos: 1,
                delete: usize::MAX,
                insert: String::new(),
            }],
        );
        assert_eq!(bad.unwrap_err().code(), "INVALID_RANGE");
        let bad = apply_ops(
            &d,
            &[SceneOp::Mark {
                node: b.clone(),
                start: 0,
                end: 2,
                key: "blink".into(),
                value: json!(true),
            }],
        );
        assert_eq!(bad.unwrap_err().code(), "UNKNOWN_MARK");
        let bad = apply_ops(
            &d,
            &[SceneOp::Mark {
                node: b,
                start: 3,
                end: 3,
                key: "bold".into(),
                value: json!(true),
            }],
        );
        assert_eq!(bad.unwrap_err().code(), "INVALID_RANGE");
    }

    #[test]
    fn backlinks_follow_edits_and_deletes() {
        let d = doc(1);
        let c = apply_ops(&d, &ops(r#"[{"op":"create","kind":"NotebookDoc","client_id":"n"},{"op":"create","kind":"RichBlock","parent":"$n","client_id":"b","text":"see [[wikilink:019a-node]] and [[cite:src-1]]"}]"#)).unwrap();
        let b = c[1].node_id.clone();
        assert_eq!(
            backlinks_of(&d, "019a-node"),
            vec![json!({"source": b, "kind": "wikilink"})]
        );
        assert_eq!(backlinks_of(&d, "src-1").len(), 1);
        // remove the wikilink from the text: its backlink goes, the cite stays
        apply_ops(
            &d,
            &[SceneOp::EditText {
                node: b.clone(),
                pos: 4,
                delete: 22,
                insert: String::new(),
            }],
        )
        .unwrap();
        assert!(backlinks_of(&d, "019a-node").is_empty());
        assert_eq!(backlinks_of(&d, "src-1").len(), 1);
        apply_ops(&d, &[SceneOp::Delete { node: b }]).unwrap();
        assert!(backlinks_of(&d, "src-1").is_empty());
    }

    #[test]
    fn concurrent_moves_converge_to_a_valid_projection() {
        let a = doc(1);
        let c = apply_ops(
            &a,
            &ops(r#"[{"op":"create","kind":"SpatialCanvas","client_id":"c"},
            {"op":"create","kind":"Frame","parent":"$c","client_id":"x"},
            {"op":"create","kind":"Frame","parent":"$c","client_id":"y"}]"#),
        )
        .unwrap();
        let (x, y) = (c[1].node_id.clone(), c[2].node_id.clone());
        let b = doc(2);
        b.import(&a.export(loro::ExportMode::Snapshot).unwrap())
            .unwrap();
        // a: x under y; b: y under x (a cycle once merged)
        apply_ops(
            &a,
            &[SceneOp::Move {
                node: x.clone(),
                parent: Some(y.clone()),
                index: None,
            }],
        )
        .unwrap();
        apply_ops(
            &b,
            &[SceneOp::Move {
                node: y.clone(),
                parent: Some(x.clone()),
                index: None,
            }],
        )
        .unwrap();
        a.import(&b.export(loro::ExportMode::Snapshot).unwrap())
            .unwrap();
        b.import(&a.export(loro::ExportMode::Snapshot).unwrap())
            .unwrap();
        let (ra, _) = project(&a);
        let (rb, _) = project(&b);
        assert_eq!(ra, rb, "both peers project the same scene");
        assert_eq!(ra.len(), 3);
        assert!(ra.iter().all(|r| r.valid));
    }

    #[test]
    fn invalid_remote_kind_is_projected_invalid_without_links() {
        let a = doc(1);
        // simulate a remote peer writing an unchecked node: raw tree API
        let tree = a.get_tree(SCENE_TREE);
        let n = tree.create(None).unwrap();
        let m = tree.get_meta(n).unwrap();
        m.insert("kind", "JournalEntry").unwrap(); // not allowed at the root
        let t = m.insert_container("text", LoroText::new()).unwrap();
        t.insert(0, "[[wikilink:target]]").unwrap();
        a.commit();
        update_backlinks(&a).unwrap();
        let (rows, links) = project(&a);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].valid);
        assert!(links.is_empty());
        assert!(backlinks_of(&a, "target").is_empty());
    }

    fn legacy() -> (Vec<LegacyBoard>, Vec<LegacyJournalEntry>) {
        let board = LegacyBoard {
            id: "b1".into(),
            name: "Board".into(),
            surface: "human".into(),
            archived: false,
            created_at: "2026-11-01T00:00:00Z".into(),
            elements: vec![
                LegacyElement {
                    element_id: "e2".into(),
                    data: r#"{"type":"text","text":"hi [[wikilink:g1]]","x":1,"y":2}"#.into(),
                    index: Some("a1".into()),
                    author_kind: "human".into(),
                    author_id: "u".into(),
                },
                LegacyElement {
                    element_id: "e1".into(),
                    data: r#"{"type":"rectangle","x":0,"y":0,"width":10,"height":5}"#.into(),
                    index: Some("a0".into()),
                    author_kind: "agent".into(),
                    author_id: "a".into(),
                },
                LegacyElement {
                    element_id: "e3".into(),
                    data: "{not json".into(),
                    index: None,
                    author_kind: "human".into(),
                    author_id: "u".into(),
                },
            ],
        };
        let entry = |id: &str, at: &str| LegacyJournalEntry {
            id: id.into(),
            journal: "human".into(),
            author_kind: "human".into(),
            author_id: "u".into(),
            kind: "note".into(),
            title: format!("T {id}"),
            body_md: format!("body {id}"),
            tags: r#"["x"]"#.into(),
            done_at: None,
            archived_at: None,
            created_at: at.into(),
            updated_at: at.into(),
        };
        (
            vec![board],
            vec![
                entry("j1", "2026-11-02T10:00:00Z"),
                entry("j2", "2026-11-02T11:00:00Z"),
                entry("j3", "2026-11-03T09:00:00Z"),
            ],
        )
    }

    #[test]
    fn legacy_import_is_lossless_idempotent_and_deterministic() {
        let (boards, journal) = legacy();
        let a = doc(7);
        assert_eq!(add_legacy(&a, &boards, &journal).unwrap(), 1 + 3 + 2 + 3);
        assert_eq!(
            add_legacy(&a, &boards, &journal).unwrap(),
            0,
            "rerun adds nothing"
        );
        let (rows, links) = project(&a);
        assert!(rows.iter().all(|r| r.valid), "{rows:#?}");
        let by_legacy: HashMap<_, _> = rows
            .iter()
            .filter_map(|r| r.legacy_id.clone().map(|l| (l, r)))
            .collect();
        assert_eq!(
            by_legacy["whiteboard_element:b1/e2"].text,
            "hi [[wikilink:g1]]"
        );
        assert_eq!(by_legacy["whiteboard_element:b1/e2"].kind, "TextNode");
        assert_eq!(
            by_legacy["whiteboard_element:b1/e3"].meta["legacy_raw"],
            "{not json"
        );
        assert_eq!(
            by_legacy["whiteboard_element:b1/e1"].meta["legacy_element"]["width"],
            10
        );
        assert_eq!(by_legacy["journal:j2"].text, "body j2");
        assert_eq!(by_legacy["journal:j2"].meta["tags"], json!(["x"]));
        assert_eq!(rows.iter().filter(|r| r.kind == "JournalDay").count(), 2);
        assert_eq!(links.len(), 1);
        // same input + same fixed peer => byte-identical document
        let b = doc(7);
        add_legacy(&b, &boards, &journal).unwrap();
        assert_eq!(
            a.export(loro::ExportMode::Snapshot).unwrap(),
            b.export(loro::ExportMode::Snapshot).unwrap()
        );
    }

    #[test]
    fn two_independent_imports_merge_without_duplicates() {
        let (boards, journal) = legacy();
        let a = doc(11);
        let b = doc(12);
        add_legacy(&a, &boards, &journal).unwrap();
        add_legacy(&b, &boards, &journal).unwrap();
        a.import(&b.export(loro::ExportMode::Snapshot).unwrap())
            .unwrap();
        let (rows, _) = project(&a);
        let valid: Vec<_> = rows
            .iter()
            .filter(|r| r.valid && r.legacy_id.is_some())
            .collect();
        let mut ids: Vec<_> = valid.iter().map(|r| r.legacy_id.clone().unwrap()).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n, "each legacy entity is valid exactly once");
        assert_eq!(n, 1 + 3 + 3);
    }

    #[test]
    fn design_tokens_resolve_aliases_and_cycles() {
        let d = doc(1);
        let t = d.get_map(TOKENS);
        let light = t.insert_container("light", LoroMap::new()).unwrap();
        light.insert("color.bg", "#fff").unwrap();
        light
            .insert(
                "color.surface",
                json_to_loro(&json!({"$alias": "color.bg"})),
            )
            .unwrap();
        light
            .insert("loop.a", json_to_loro(&json!({"$alias": "loop.b"})))
            .unwrap();
        light
            .insert("loop.b", json_to_loro(&json!({"$alias": "loop.a"})))
            .unwrap();
        let dark = t.insert_container("dark", LoroMap::new()).unwrap();
        dark.insert(
            "color.surface",
            json_to_loro(&json!({"$alias": "color.bg"})),
        )
        .unwrap();
        let def = t.insert_container("default", LoroMap::new()).unwrap();
        def.insert("color.bg", "#000").unwrap();
        d.commit();
        let r = design_tokens(&d);
        assert_eq!(r["light"]["color.surface"]["value"], "#fff");
        assert_eq!(
            r["dark"]["color.surface"]["value"], "#000",
            "falls back to default"
        );
        assert_eq!(r["light"]["loop.a"]["value"], Value::Null);
    }
}
