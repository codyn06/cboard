//! One search over the open project's notebooks, documents, design canvases and graph (#431).

use super::uuid_segment;
use crate::{
    app::{blocking, Call, Reply},
    errors::{map_access, rest_graph_error, ApiError, ApiResult},
};
use cboard_core::{
    policy::Action,
    scene::{PageTemplate, NOTEBOOK_FORMATS},
};
use cboard_storage::{
    access::{self, Principal},
    graph::read::Reader,
};
use rusqlite::{Connection, OptionalExtension as _};
use serde_json::{json, Value};
use std::{collections::HashMap, rc::Rc};

const MAX_QUERY_CHARS: usize = 200;
/// Hits of one group.
const DEFAULT_LIMIT: usize = 8;
const MAX_LIMIT: usize = 50;
const SNIPPET_CHARS: usize = 120;
/// Longest parent chain followed; a longer one is a cycle.
const MAX_DEPTH: usize = 64;

/// The text predicate of `query_scene` and of this search over `scene_nodes`, and the value to
/// bind at `?param`. The trigram index needs 3+ characters; shorter text is a substring match.
pub(crate) fn scene_text_match(text: &str, param: usize) -> (String, String) {
    if text.chars().count() >= 3 {
        (
            format!(
                "rowid IN (SELECT rowid FROM scene_nodes_fts WHERE scene_nodes_fts MATCH ?{param})"
            ),
            format!("\"{}\"", text.replace('"', "\"\"")),
        )
    } else {
        (
            format!("(instr(lower(title), lower(?{param})) > 0 OR instr(lower(text), lower(?{param})) > 0)"),
            text.to_owned(),
        )
    }
}

/// `GET /v1/projects/:id/search?q=&limit=`: up to `limit` hits per group. Access as `scene::get`;
/// graph hits also follow the caller's graph visibility.
pub async fn get(call: &mut Call, project: &str) -> ApiResult<Reply> {
    let project = uuid_segment(project, "project id")?;
    let (mut q, mut limit) = (String::new(), DEFAULT_LIMIT);
    for (name, value) in form_urlencoded::parse(call.query.as_deref().unwrap_or("").as_bytes()) {
        match name.as_ref() {
            "q" => q = value.into_owned(),
            "limit" => limit = value.parse().unwrap_or(DEFAULT_LIMIT),
            _ => {}
        }
    }
    let limit = limit.clamp(1, MAX_LIMIT);
    let q: String = q
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_QUERY_CHARS)
        .collect();
    let q = q.trim().to_owned();
    let principal = Principal::Human { id: call.actor() };
    let body = blocking(&call.st, move |st| {
        st.read(|conn| {
            let id = access::authorize(
                conn,
                st.now(),
                &principal,
                &project,
                Action::JournalRead,
                None,
            )
            .map_err(map_access)?
            .id;
            if q.is_empty() {
                return Ok(json!({"hits": [], "truncated": false}));
            }
            let graph = access::authorize(conn, st.now(), &principal, &id, Action::GraphRead, None);
            // The two halves cost about the same, so each gets a reader.
            let (scene, graph) = std::thread::scope(|threads| {
                let graph = graph.ok().map(|graph| {
                    let q = &q;
                    threads.spawn(move || -> ApiResult<_> {
                        let conn = st.db.reader()?;
                        Reader::new(&conn, &graph.id, graph.read_context)
                            .and_then(|r| r.search_text(q, limit as i64 + 1))
                            .map_err(rest_graph_error)
                    })
                });
                let mut scene = Scene::new(conn, &id, &q, limit);
                let found = scene.search().map(|()| scene);
                let graph = graph.map(|t| {
                    t.join()
                        .map_err(|_| ApiError::internal("graph search panicked"))
                });
                (found, graph)
            });
            let scene = scene?;
            let mut truncated = scene.truncated;
            let mut hits: Vec<Value> = scene.groups.into_iter().flatten().collect();
            if let Some(rows) = graph {
                let mut rows = rows??;
                truncated |= rows.len() > limit;
                rows.truncate(limit);
                hits.extend(rows.into_iter().map(|r| {
                    json!({"group": "graph", "id": r.id, "type": r.ty, "title": r.title,
                        "snippet": snippet(&[&r.body, &r.title], &q)})
                }));
            }
            Ok(json!({"hits": hits, "truncated": truncated}))
        })
    })
    .await?;
    Ok(Reply::ok(body))
}

struct Node {
    parent: Option<String>,
    kind: String,
    title: String,
    format: Option<String>,
    template: Option<String>,
    design: bool,
    /// Valid, and not imported from the legacy boards or journal.
    shown: bool,
}

struct Scene<'a> {
    conn: &'a Connection,
    project: &'a str,
    query: &'a str,
    limit: usize,
    nodes: HashMap<String, Option<Rc<Node>>>,
    /// Page ids of each notebook in the order the app numbers them.
    pages: HashMap<String, Rc<Vec<String>>>,
    /// The canvas the app can show when the project has no design page.
    fallback_canvas: Option<Option<String>>,
    /// Notebooks, documents, canvas.
    groups: [Vec<Value>; 3],
    truncated: bool,
}

const NOTEBOOKS: usize = 0;
const DOCUMENTS: usize = 1;
const CANVAS: usize = 2;

impl<'a> Scene<'a> {
    fn new(conn: &'a Connection, project: &'a str, query: &'a str, limit: usize) -> Self {
        Self {
            conn,
            project,
            query,
            limit,
            nodes: HashMap::new(),
            pages: HashMap::new(),
            fallback_canvas: None,
            groups: Default::default(),
            truncated: false,
        }
    }

    /// Titles of containers first, then text, until every group is full.
    fn search(&mut self) -> rusqlite::Result<()> {
        let (matches, arg) = scene_text_match(self.query, 2);
        // The group of the hits under each parent, so a full group is not walked again.
        let mut under: HashMap<String, usize> = HashMap::new();
        // With the trigram index, `+` lets the matched rowids drive the read: the table's order.
        let (project, kind) = match self.query.chars().count() >= 3 {
            true => ("+project_id", "+kind"),
            false => ("project_id", "kind"),
        };
        for kinds in [
            "'NotebookDoc','SpatialCanvas','Frame','Group','VectorPath','BooleanOp','ImageNode',
             'ComponentMaster','ComponentInstance','VariantSet'",
            "'RichBlock','TextNode'",
        ] {
            let mut stmt = self.conn.prepare_cached(&format!(
                "SELECT node_id, title, text, parent_id FROM scene_nodes
                 WHERE {project} = ?1 AND valid = 1 AND {matches} AND {kind} IN ({kinds})"
            ))?;
            let mut rows = stmt.query([self.project, &arg])?;
            while let Some(row) = rows.next()? {
                let parent: Option<String> = row.get(3)?;
                let full = |g: &usize| self.groups[*g].len() >= self.limit;
                if parent.as_ref().and_then(|p| under.get(p)).is_some_and(full) {
                    self.truncated = true;
                    continue;
                }
                let (title, text): (String, String) = (row.get(1)?, row.get(2)?);
                if !self.matches_plain(&[&title, &text]) {
                    continue;
                }
                let id: String = row.get(0)?;
                let Some((group, mut hit)) = self.place(&id)? else {
                    continue;
                };
                if let Some(parent) = parent {
                    under.insert(parent, group);
                }
                if self.groups[group].len() < self.limit {
                    hit["snippet"] = snippet(&[&text, &title], self.query);
                    self.groups[group].push(hit);
                } else {
                    self.truncated = true;
                    if self.groups.iter().all(|g| g.len() >= self.limit) {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether a match stands in the text people read, not only in a link's id.
    fn matches_plain(&self, texts: &[&str]) -> bool {
        let query = self.query.to_lowercase();
        texts.iter().all(|t| !t.contains("[["))
            || texts
                .iter()
                .any(|t| without_links(t).to_lowercase().contains(&query))
    }

    fn node(&mut self, id: &str) -> rusqlite::Result<Option<Rc<Node>>> {
        if let Some(n) = self.nodes.get(id) {
            return Ok(n.clone());
        }
        let node = self
            .conn
            .prepare_cached(
                "SELECT parent_id, kind, title, valid, json_extract(meta, '$.format'),
                    json_extract(meta, '$.template'), json_extract(meta, '$.surface') = 'design',
                    json_extract(meta, '$.legacy_id') IS NOT NULL
                 FROM scene_nodes WHERE project_id = ?1 AND node_id = ?2",
            )?
            .query_row([self.project, id], |r| {
                let text = |i| {
                    r.get::<_, rusqlite::types::Value>(i).map(|v| match v {
                        rusqlite::types::Value::Text(t) => Some(t),
                        _ => None,
                    })
                };
                Ok(Rc::new(Node {
                    parent: r.get(0)?,
                    kind: r.get(1)?,
                    title: r.get(2)?,
                    format: text(4)?,
                    template: text(5)?,
                    design: r.get::<_, Option<bool>>(6)? == Some(true),
                    shown: r.get::<_, bool>(3)? && !r.get::<_, bool>(7)?,
                }))
            })
            .optional()?;
        self.nodes.insert(id.to_owned(), node.clone());
        Ok(node)
    }

    /// The group and place of a matching node, or none when the app cannot open it.
    fn place(&mut self, id: &str) -> rusqlite::Result<Option<(usize, Value)>> {
        // The node and its ancestors, the root last.
        let mut chain: Vec<(String, Rc<Node>)> = Vec::new();
        let mut next = Some(id.to_owned());
        while let Some(id) = next {
            let Some(node) = self.node(&id)? else {
                return Ok(None);
            };
            if !node.shown || chain.len() == MAX_DEPTH {
                return Ok(None);
            }
            next = node.parent.clone();
            chain.push((id, node));
        }
        let Some((root_id, root)) = chain.pop() else {
            return Ok(None);
        };
        chain.reverse();
        match root.kind.as_str() {
            "NotebookDoc" => self.in_notebook(&root_id, &root, &chain),
            "SpatialCanvas" => {
                if !root.design && self.fallback_canvas()? != Some(root_id.as_str()) {
                    return Ok(None);
                }
                // An imported PDF's pages are not layers of the design canvas.
                if chain.iter().any(|(_, n)| n.kind == "PdfDocument") {
                    return Ok(None);
                }
                let layer = chain.last().map(|(id, _)| id);
                let title = or_untitled(&root.title, "Untitled page");
                Ok(Some((
                    CANVAS,
                    json!({"group": "canvas", "id": layer.unwrap_or(&root_id), "page": root_id,
                        "title": title, "layer": layer}),
                )))
            }
            _ => Ok(None),
        }
    }

    /// `below` runs from the notebook's child down to the matching node.
    fn in_notebook(
        &mut self,
        id: &str,
        root: &Node,
        below: &[(String, Rc<Node>)],
    ) -> rusqlite::Result<Option<(usize, Value)>> {
        let (mut page, mut number, mut block) = (None, None, None);
        if let Some((_, node)) = below.first() {
            // A page is the notebook's child, or the child of its PDF.
            let at = usize::from(node.kind == "PdfDocument");
            let Some((page_id, _)) = below.get(at) else {
                return Ok(None);
            };
            let pages = self.pages(id)?;
            let Some(i) = pages.iter().position(|p| p == page_id) else {
                return Ok(None);
            };
            match below.get(at + 1..).unwrap_or_default() {
                [] => {}
                [(b, n)] if n.kind == "RichBlock" || (at == 1 && n.kind == "TextNode") => {
                    block = Some(b.clone());
                }
                _ => return Ok(None),
            }
            (page, number) = (Some(page_id.clone()), Some(i + 1));
        }
        let document = match root.format.as_deref() {
            Some(f) if NOTEBOOK_FORMATS.contains(&f) => f == "document",
            _ => self.starts_with_doc_page(id)?,
        };
        let (group, name, untitled) = if document {
            (DOCUMENTS, "documents", "Untitled document")
        } else {
            (NOTEBOOKS, "notebooks", "Untitled notebook")
        };
        let hit = block.clone().or_else(|| page.clone());
        Ok(Some((
            group,
            json!({"group": name, "id": hit.as_deref().unwrap_or(id), "container": id,
                "title": or_untitled(&root.title, untitled), "page": page,
                "pageNumber": number, "block": block}),
        )))
    }

    fn pages(&mut self, notebook: &str) -> rusqlite::Result<Rc<Vec<String>>> {
        if let Some(p) = self.pages.get(notebook) {
            return Ok(p.clone());
        }
        let mut children = self.conn.prepare_cached(
            "SELECT node_id, kind, json_extract(meta, '$.asset') IS NOT NULL FROM scene_nodes
             WHERE project_id = ?1 AND parent_id = ?2 AND valid = 1
               AND json_extract(meta, '$.legacy_id') IS NULL ORDER BY position",
        )?;
        let rows: Vec<(String, String, bool)> = children
            .query_map([self.project, notebook], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut pages = Vec::new();
        for (id, kind, asset) in rows {
            match kind.as_str() {
                "SpatialCanvas" => pages.push(id),
                "PdfDocument" if asset => {
                    let of_pdf: Vec<(String, String, bool)> = children
                        .query_map([self.project, id.as_str()], |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                        })?
                        .collect::<Result<_, _>>()?;
                    pages.extend(
                        of_pdf
                            .into_iter()
                            .filter(|(_, k, _)| k == "PdfPage")
                            .map(|(id, _, _)| id),
                    );
                }
                _ => {}
            }
        }
        let pages = Rc::new(pages);
        self.pages.insert(notebook.to_owned(), pages.clone());
        Ok(pages)
    }

    /// Rows written before `format` existed: a document starts with a `doc` page.
    fn starts_with_doc_page(&mut self, notebook: &str) -> rusqlite::Result<bool> {
        let Some(first) = self.pages(notebook)?.first().cloned() else {
            return Ok(false);
        };
        Ok(self
            .node(&first)?
            .and_then(|n| n.template.as_deref().and_then(PageTemplate::parse))
            == Some(PageTemplate::Doc))
    }

    fn fallback_canvas(&mut self) -> rusqlite::Result<Option<&str>> {
        if self.fallback_canvas.is_none() {
            let first = self
                .conn
                .query_row(
                    "SELECT node_id FROM scene_nodes AS c WHERE project_id = ?1 AND valid = 1
                       AND kind = 'SpatialCanvas' AND parent_id IS NULL
                       AND json_extract(meta, '$.legacy_id') IS NULL
                       AND NOT EXISTS (SELECT 1 FROM scene_nodes WHERE project_id = ?1 AND valid = 1
                         AND kind = 'SpatialCanvas' AND parent_id IS NULL
                         AND json_extract(meta, '$.legacy_id') IS NULL
                         AND json_extract(meta, '$.surface') = 'design')
                     ORDER BY position LIMIT 1",
                    [self.project],
                    |r| r.get(0),
                )
                .optional()?;
            self.fallback_canvas = Some(first);
        }
        Ok(self.fallback_canvas.as_ref().and_then(Option::as_deref))
    }
}

fn or_untitled<'a>(title: &'a str, untitled: &'a str) -> &'a str {
    if title.trim().is_empty() {
        untitled
    } else {
        title
    }
}

/// `text` without its `[[cite:…]]` and `[[wikilink:…]]` tokens, which the app draws as chips.
fn without_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("[[") {
        let token = &rest[at + 2..];
        let link = token.starts_with("cite:") || token.starts_with("wikilink:");
        match token.find("]]").filter(|_| link) {
            Some(end) => {
                out.push_str(&rest[..at]);
                rest = &token[end + 2..];
            }
            None => {
                out.push_str(&rest[..at + 2]);
                rest = token;
            }
        }
    }
    out + rest
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// About [`SNIPPET_CHARS`] characters of the first text that holds the query, or else one of its
/// words, split around the match. With no match, the start of the first text that is not empty.
fn snippet(texts: &[&str], query: &str) -> Value {
    let flat = |t: &str| -> Vec<char> {
        without_links(t)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .collect()
    };
    let texts: Vec<Vec<char>> = texts.iter().map(|t| flat(t)).collect();
    let needles = std::iter::once(flat(query)).chain(
        query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() > 1)
            .map(flat),
    );
    let found = needles
        .map(|n| n.into_iter().map(lower).collect::<Vec<_>>())
        .filter(|n| !n.is_empty())
        .find_map(|needle| {
            texts.iter().find_map(|t| {
                t.windows(needle.len())
                    .position(|w| w.iter().zip(&needle).all(|(a, b)| lower(*a) == *b))
                    .map(|at| (t, at, needle.len()))
            })
        });
    let empty = Vec::new();
    let (text, at, len) = found.unwrap_or_else(|| {
        let first = texts.iter().find(|t| !t.is_empty()).unwrap_or(&empty);
        (first, 0, 0)
    });
    let len = len.min(SNIPPET_CHARS);
    let room = SNIPPET_CHARS - len;
    // A third of the room before the match, more when the text ends soon after it.
    let after = text.len() - at - len;
    let start = at.saturating_sub((room / 3).max(room.saturating_sub(after)));
    let end = text.len().min(start + SNIPPET_CHARS);
    let part = |a: usize, b: usize| text[a..b].iter().collect::<String>();
    let before = part(start, at);
    let mark = part(at, at + len);
    let rest = part(at + len, end.max(at + len));
    let dots = |cut: bool| if cut { "…" } else { "" };
    json!({
        "before": format!("{}{before}", dots(start > 0)),
        "mark": mark,
        "after": format!("{rest}{}", dots(end < text.len())),
    })
}
