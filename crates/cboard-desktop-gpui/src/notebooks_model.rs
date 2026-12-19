//! Pure state and op builders of the Notebooks surface (M3b): no GPUI, no I/O. The list, page and
//! block rules come from `cboard_web::notes` so the native and web clients read one scene the
//! same way; this module adds only the selection that survives surface switches and the few
//! writes the native surface makes (create, rename, delete, add a page or text box, edit text).

use cboard_core::scene::{PageTemplate, SceneOp};
use cboard_web::{
    model::{SceneNode, SceneResponse},
    notes::{self, Block, Notebook, NotesFilter, Page},
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Which notebook and page are open. It lives on the app, not the view, so switching to another
/// surface and back reopens the same page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotebookSelection {
    pub notebook: Option<String>,
    pub page: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LoadState {
    #[default]
    Loading,
    Ready,
    Failed(String),
}

#[derive(Debug, Default)]
pub struct NotebookState {
    pub load: LoadState,
    /// Handwritten notebooks only; typed Documents are listed elsewhere (#316).
    pub list: Vec<Notebook>,
    pub selection: NotebookSelection,
    pub pages: Vec<Page>,
    /// A notebook just created whose list entry has not arrived yet stays open meanwhile.
    awaiting_list: bool,
}

impl NotebookState {
    pub fn with_selection(selection: NotebookSelection) -> Self {
        Self {
            selection,
            ..Self::default()
        }
    }

    /// Takes a full scene read. Opens the first notebook when none is open or the open one is
    /// gone; a truncated read or a notebook still awaiting its list entry never closes it.
    pub fn apply_list(&mut self, resp: &SceneResponse) {
        self.list = notes::notebooks(resp)
            .into_iter()
            .filter(|nb| NotesFilter::Notebooks.shows(nb))
            .collect();
        self.load = LoadState::Ready;
        let open = self.selection.notebook.clone();
        match open {
            Some(id) if self.list.iter().any(|n| n.id == id) => self.awaiting_list = false,
            Some(_) if self.awaiting_list || resp.truncated => {}
            _ => {
                self.selection = NotebookSelection {
                    notebook: self.list.first().map(|n| n.id.clone()),
                    page: None,
                };
                self.pages.clear();
            }
        }
    }

    /// Takes the `?root=<notebook>` read of the open notebook. Ignored when another notebook
    /// has been opened since the read began.
    pub fn apply_pages(&mut self, notebook: &str, resp: &SceneResponse) -> bool {
        if self.selection.notebook.as_deref() != Some(notebook) {
            return false;
        }
        self.pages = notes::pages_of(resp, notebook);
        let keep = self
            .selection
            .page
            .as_ref()
            .is_some_and(|id| self.pages.iter().any(|p| &p.id == id));
        if !keep {
            self.selection.page = self.pages.first().map(|p| p.id.clone());
        }
        true
    }

    pub fn fail(&mut self, message: String) {
        self.load = LoadState::Failed(message);
    }

    pub fn select_notebook(&mut self, id: &str) -> bool {
        if self.selection.notebook.as_deref() == Some(id) {
            return false;
        }
        self.selection = NotebookSelection {
            notebook: Some(id.to_owned()),
            page: None,
        };
        self.pages.clear();
        true
    }

    pub fn select_page(&mut self, id: &str) -> bool {
        if self.selection.page.as_deref() == Some(id) || !self.pages.iter().any(|p| p.id == id) {
            return false;
        }
        self.selection.page = Some(id.to_owned());
        true
    }

    /// Opens a notebook this client just created, before the list read shows it.
    pub fn open_created(&mut self, id: String) {
        self.selection = NotebookSelection {
            notebook: Some(id),
            page: None,
        };
        self.pages.clear();
        self.awaiting_list = true;
    }

    pub fn selected_notebook(&self) -> Option<&Notebook> {
        let id = self.selection.notebook.as_deref()?;
        self.list.iter().find(|n| n.id == id)
    }

    pub fn selected_page_index(&self) -> Option<usize> {
        let id = self.selection.page.as_deref()?;
        self.pages.iter().position(|p| p.id == id)
    }

    pub fn selected_page(&self) -> Option<&Page> {
        self.selected_page_index().map(|i| &self.pages[i])
    }

    pub fn block(&self, id: &str) -> Option<&Block> {
        self.pages
            .iter()
            .flat_map(|p| p.blocks.iter())
            .find(|b| b.id == id)
    }

    /// Shows an edit before the server's read confirms it: the block takes the plain new text (its
    /// marks come back with the next read) or leaves the page when emptied.
    pub fn set_block_text(&mut self, id: &str, text: &str) {
        for page in &mut self.pages {
            if text.is_empty() {
                page.blocks.retain(|b| b.id != id);
            } else if let Some(b) = page.blocks.iter_mut().find(|b| b.id == id) {
                b.spans = vec![cboard_core::notes::Span::plain(text)];
            }
        }
    }

    pub fn set_title(&mut self, id: &str, title: &str) {
        if let Some(nb) = self.list.iter_mut().find(|n| n.id == id) {
            nb.title = title.trim().to_owned();
        }
    }

    /// The first "Notebook N" not already a title in the list.
    pub fn next_notebook_title(&self) -> String {
        (self.list.len() + 1..)
            .map(|n| format!("Notebook {n}"))
            .find(|t| !self.list.iter().any(|nb| &nb.title == t))
            .unwrap_or_else(|| "Notebook 1".to_owned())
    }
}

pub fn empty_scene() -> SceneResponse {
    serde_json::from_value(json!({ "nodes": [] })).expect("an empty scene is valid")
}

/// A new handwritten notebook: ruled first page, `meta.format: "notebook"` (#316).
pub fn create_notebook_ops(title: &str) -> Value {
    notes::create_notebook_ops(title.trim(), PageTemplate::Ruled)
}

pub fn add_page_ops(notebook: &str) -> Value {
    notes::add_page_ops(notebook, PageTemplate::Ruled)
}

/// `None` when the title is blank or unchanged.
pub fn rename_ops(id: &str, current: &str, title: &str) -> Option<Value> {
    let title = title.trim();
    (!title.is_empty() && title != current)
        .then(|| json!([{"op": "set_meta", "node": id, "key": "title", "value": title}]))
}

pub fn delete_ops(id: &str) -> Value {
    json!([{"op": "delete", "node": id}])
}

/// Page-local top-left of the next text box: below the lowest placed box, on a 56 px rhythm.
pub fn next_box_origin(page: &Page) -> (f64, f64) {
    let bottom = page
        .blocks
        .iter()
        .filter_map(|b| b.y)
        .fold(0.0_f64, f64::max);
    let y = if page.blocks.iter().any(|b| b.y.is_some()) {
        bottom + 56.0
    } else {
        48.0
    };
    (48.0, y.min(page.h - 80.0).max(0.0))
}

pub fn add_text_box_ops(page: &Page) -> Value {
    notes::add_block_ops(&page.id, None, Some(next_box_origin(page)))
}

/// Ops turning `block`'s text into `new_text`: one `EditText` over the changed range (Unicode
/// scalars, as the server counts them), or a delete when the text is emptied. `None` when
/// nothing changed.
pub fn edit_block_ops(block: &Block, new_text: &str) -> Option<Value> {
    let old = notes::text_of(&block.spans);
    if old == new_text {
        return None;
    }
    if new_text.is_empty() {
        return Some(json!([{"op": "delete", "node": block.id}]));
    }
    let (pos, delete, insert) = notes::diff_edit(&old, new_text)?;
    Some(
        json!([{"op": "edit_text", "node": block.id, "pos": pos, "delete": delete, "insert": insert}]),
    )
}

fn find<'a>(resp: &'a mut SceneResponse, id: &str) -> Option<&'a mut SceneNode> {
    resp.nodes.iter_mut().find(|n| n.id == id)
}

/// Applies `ops` to a local copy of the scene, for a client with no server (tests). The
/// connected path never does this: it writes through the API and reads the scene back. Returns
/// the id given to each created node, by `client_id`.
pub fn apply_local(
    resp: &mut SceneResponse,
    ops: &Value,
    seq: &mut u64,
) -> Result<HashMap<String, String>, String> {
    let ops: Vec<SceneOp> = serde_json::from_value(ops.clone()).map_err(|e| e.to_string())?;
    let mut named: HashMap<String, String> = HashMap::new();
    let resolve = |named: &HashMap<String, String>, r: &str| match r.strip_prefix('$') {
        Some(key) => named.get(key).cloned().unwrap_or_else(|| r.to_owned()),
        None => r.to_owned(),
    };
    for op in ops {
        match op {
            SceneOp::Create {
                kind,
                parent,
                index,
                client_id,
                meta,
                text,
            } => {
                *seq += 1;
                let id = format!("{seq}@local");
                let parent = parent.map(|p| resolve(&named, &p));
                let mut siblings: Vec<&mut SceneNode> = resp
                    .nodes
                    .iter_mut()
                    .filter(|n| n.parent == parent)
                    .collect();
                let at = index.unwrap_or(siblings.len()).min(siblings.len());
                for s in siblings.iter_mut().filter(|s| s.position >= at as i64) {
                    s.position += 1;
                }
                let title = meta
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                resp.nodes.push(SceneNode {
                    id: id.clone(),
                    kind: kind.as_str().to_owned(),
                    parent,
                    position: at as i64,
                    title,
                    text: text.unwrap_or_default(),
                    meta: Value::Object(meta),
                    richtext: Value::Null,
                });
                if let Some(c) = client_id {
                    named.insert(c, id);
                }
            }
            SceneOp::SetMeta { node, key, value } => {
                let node = resolve(&named, &node);
                let n = find(resp, &node).ok_or(format!("node not found: {node}"))?;
                let mut meta = n.meta.as_object().cloned().unwrap_or_else(Map::new);
                if value.is_null() {
                    meta.remove(&key);
                } else {
                    meta.insert(key.clone(), value.clone());
                }
                if key == "title" {
                    n.title = value.as_str().unwrap_or_default().to_owned();
                }
                n.meta = Value::Object(meta);
            }
            SceneOp::Delete { node } => {
                let node = resolve(&named, &node);
                let mut doomed = vec![node];
                let mut i = 0;
                while i < doomed.len() {
                    let parent = doomed[i].clone();
                    doomed.extend(
                        resp.nodes
                            .iter()
                            .filter(|n| n.parent.as_deref() == Some(parent.as_str()))
                            .map(|n| n.id.clone()),
                    );
                    i += 1;
                }
                resp.nodes.retain(|n| !doomed.contains(&n.id));
            }
            SceneOp::EditText {
                node,
                pos,
                delete,
                insert,
            } => {
                let node = resolve(&named, &node);
                let n = find(resp, &node).ok_or(format!("node not found: {node}"))?;
                let chars: Vec<char> = n.text.chars().collect();
                if pos > chars.len() || pos + delete > chars.len() {
                    return Err(format!("text range out of bounds on {node}"));
                }
                n.text = chars[..pos]
                    .iter()
                    .chain(insert.chars().collect::<Vec<_>>().iter())
                    .chain(chars[pos + delete..].iter())
                    .collect();
                n.richtext = Value::Null;
            }
            SceneOp::Move { .. } | SceneOp::Mark { .. } => {
                return Err("unsupported local op".into());
            }
        }
    }
    Ok(named)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(nodes: Value) -> SceneResponse {
        serde_json::from_value(json!({ "nodes": nodes })).unwrap()
    }

    fn two_notebooks() -> SceneResponse {
        resp(json!([
            {"id": "1@1", "kind": "NotebookDoc", "parent": null, "position": 0, "title": "Alpha", "meta": {"title": "Alpha", "format": "notebook"}},
            {"id": "2@1", "kind": "NotebookDoc", "parent": null, "position": 1, "title": "Beta", "meta": {"title": "Beta", "format": "notebook"}},
            {"id": "3@1", "kind": "NotebookDoc", "parent": null, "position": 2, "title": "Typed", "meta": {"title": "Typed", "format": "document"}},
            {"id": "4@1", "kind": "SpatialCanvas", "parent": "2@1", "position": 0, "meta": {"template": "ruled"}},
            {"id": "5@1", "kind": "SpatialCanvas", "parent": "2@1", "position": 1, "meta": {"template": "grid"}},
            {"id": "6@1", "kind": "RichBlock", "parent": "4@1", "position": 0, "text": "héllo", "meta": {"block": "paragraph", "x": 10, "y": 20, "w": 300}}
        ]))
    }

    #[test]
    fn list_shows_notebooks_only_and_opens_the_first() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        let titles: Vec<_> = st.list.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["Alpha", "Beta"]);
        assert_eq!(st.selection.notebook.as_deref(), Some("1@1"));
        assert_eq!(st.load, LoadState::Ready);
    }

    #[test]
    fn selection_survives_a_reload_and_falls_back_when_the_notebook_is_gone() {
        let r = two_notebooks();
        let mut st = NotebookState::with_selection(NotebookSelection {
            notebook: Some("2@1".into()),
            page: Some("5@1".into()),
        });
        st.apply_list(&r);
        assert!(st.apply_pages("2@1", &r));
        assert_eq!(st.selection.notebook.as_deref(), Some("2@1"));
        assert_eq!(st.selection.page.as_deref(), Some("5@1"));
        assert_eq!(st.pages.len(), 2);

        let mut gone = r.clone();
        gone.nodes.retain(|n| n.id != "2@1");
        st.apply_list(&gone);
        assert_eq!(st.selection.notebook.as_deref(), Some("1@1"));
        assert!(st.pages.is_empty());
    }

    #[test]
    fn a_stale_page_read_for_another_notebook_is_ignored() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        assert!(st.select_notebook("2@1"));
        assert!(!st.apply_pages("1@1", &r));
        assert!(st.pages.is_empty());
        assert!(!st.select_notebook("2@1"));
    }

    #[test]
    fn a_created_notebook_stays_open_until_its_list_entry_arrives() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        st.open_created("9@1".into());
        st.apply_list(&r);
        assert_eq!(st.selection.notebook.as_deref(), Some("9@1"));
        let mut with = r.clone();
        with.nodes.push(
            serde_json::from_value(json!({"id": "9@1", "kind": "NotebookDoc", "parent": null, "position": 3, "title": "New", "meta": {"format": "notebook"}})).unwrap(),
        );
        st.apply_list(&with);
        assert_eq!(st.selection.notebook.as_deref(), Some("9@1"));
        let mut truncated = r.clone();
        truncated.truncated = true;
        st.apply_list(&truncated);
        assert_eq!(st.selection.notebook.as_deref(), Some("9@1"));
    }

    #[test]
    fn titles_and_ops_match_the_server_schema() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        assert_eq!(st.next_notebook_title(), "Notebook 3");
        let ops = create_notebook_ops(" Fresh ");
        assert_eq!(ops[0]["meta"]["format"], "notebook");
        assert_eq!(ops[0]["meta"]["title"], "Fresh");
        assert_eq!(ops[1]["meta"]["template"], "ruled");
        assert_eq!(ops[1]["parent"], "$nb");
        assert!(rename_ops("1@1", "Alpha", "  ").is_none());
        assert!(rename_ops("1@1", "Alpha", "Alpha").is_none());
        assert_eq!(
            rename_ops("1@1", "Alpha", "Gamma").unwrap()[0]["value"],
            "Gamma"
        );
        assert_eq!(delete_ops("1@1")[0]["op"], "delete");
    }

    #[test]
    fn edits_count_unicode_scalars_not_bytes() {
        let r = two_notebooks();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        st.select_notebook("2@1");
        st.apply_pages("2@1", &r);
        let block = st.block("6@1").unwrap().clone();
        assert!(edit_block_ops(&block, "héllo").is_none());
        let ops = edit_block_ops(&block, "héllo wörld").unwrap();
        assert_eq!(ops[0]["pos"], 5);
        assert_eq!(ops[0]["delete"], 0);
        assert_eq!(ops[0]["insert"], " wörld");
        let ops = edit_block_ops(&block, "hllo").unwrap();
        assert_eq!(
            (ops[0]["pos"].clone(), ops[0]["delete"].clone()),
            (json!(1), json!(1))
        );
        assert_eq!(edit_block_ops(&block, "").unwrap()[0]["op"], "delete");
    }

    #[test]
    fn local_apply_creates_renames_edits_and_deletes() {
        let mut r = two_notebooks();
        let mut seq = 100;
        let named = apply_local(&mut r, &create_notebook_ops("Fresh"), &mut seq).unwrap();
        let nb = named["nb"].clone();
        let mut st = NotebookState::default();
        st.apply_list(&r);
        assert!(st.list.iter().any(|n| n.id == nb && n.title == "Fresh"));
        st.select_notebook(&nb);
        st.apply_pages(&nb, &r);
        assert_eq!(st.pages.len(), 1);

        let page = st.pages[0].clone();
        let named = apply_local(&mut r, &add_text_box_ops(&page), &mut seq).unwrap();
        st.apply_pages(&nb, &r);
        let b = named["b"].clone();
        assert_eq!(st.block(&b).unwrap().x, Some(48.0));
        let block = st.block(&b).unwrap().clone();
        apply_local(&mut r, &edit_block_ops(&block, "héllo").unwrap(), &mut seq).unwrap();
        st.apply_pages(&nb, &r);
        assert_eq!(notes::text_of(&st.block(&b).unwrap().spans), "héllo");

        apply_local(
            &mut r,
            &rename_ops(&nb, "Fresh", "Renamed").unwrap(),
            &mut seq,
        )
        .unwrap();
        st.apply_list(&r);
        assert!(st.list.iter().any(|n| n.title == "Renamed"));

        apply_local(&mut r, &delete_ops(&nb), &mut seq).unwrap();
        assert!(r.nodes.iter().all(|n| n.id != b && n.id != nb));
    }

    #[test]
    fn a_second_text_box_sits_below_the_first() {
        let r = two_notebooks();
        let pages = notes::pages_of(&r, "2@1");
        assert_eq!(next_box_origin(&pages[0]), (48.0, 76.0));
        assert_eq!(next_box_origin(&pages[1]), (48.0, 48.0));
    }
}
