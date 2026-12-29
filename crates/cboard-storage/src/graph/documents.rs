//! Documents read model (ADR 0002): tree, one page with resolved citations and staleness,
//! Markdown export (`render_view`).

use super::read::{Reader, Session};
use super::visibility::graph_visibility;
use super::*;
use cboard_core::graph::{
    documents::{parse_citations, CORE_DOCUMENTS},
    markdown::{serialise_document, MarkdownCitation, MarkdownPage},
};
use serde_json::{json, Map};
use std::collections::{HashMap, HashSet};

const CORE_TITLES: &[(&str, &str)] = &[
    ("prd", "PRD"),
    ("research", "Research"),
    ("plan", "Plan"),
    ("handoff", "Handoff"),
];
/// Upper bound on pages read per project; the convention allows far fewer.
const PAGE_LIMIT: usize = 500;
const MAX_BYTES: usize = 65000;
pub const NO_DOCUMENT_NOTE: &str = "No written document yet; showing the raw graph listing.";

pub(crate) struct Page {
    pub id: String,
    pub title: String,
    pub body: String,
    pub order: i64,
    pub overview: bool,
    pub graph_revision: i64,
    pub last_written: String,
    pub parent_id: Option<String>,
    pub citations: Vec<Value>,
    pub stale: Vec<Value>,
}

pub(crate) struct Document {
    pub slug: String,
    pub title: String,
    pub core: bool,
    /// Reading order: each top-level page followed by its subpages.
    pub pages: Vec<Page>,
}

pub(crate) struct Documents {
    pub docs: Vec<Document>,
    pub truncated: bool,
}

/// Provenance rendered readable: `path:1-9 @ abc1234`, URLs, board elements.
fn readable_source(p: &Value) -> String {
    let s = |k: &str| p[k].as_str().unwrap_or("").to_owned();
    match p["kind"].as_str().unwrap_or("") {
        "repo" => format!(
            "{}:{}-{} @ {}",
            s("path"),
            p["startLine"],
            p["endLine"],
            s("commit").chars().take(7).collect::<String>()
        ),
        "url" => s("ref"),
        "board_element" => format!("board {}, element {}", s("boardId"), s("elementId")),
        k => format!("{k} {}", s("ref")),
    }
}

fn lc(s: &str) -> (String, &str) {
    (s.to_lowercase(), s)
}

fn by_order(a: &Page, b: &Page) -> std::cmp::Ordering {
    a.order
        .cmp(&b.order)
        .then_with(|| lc(&a.title).cmp(&lc(&b.title)))
        .then_with(|| a.id.cmp(&b.id))
}

/// Every readable page of a project grouped into documents. A page citing a node the reader cannot
/// see is hidden whole (the visibility CTE), so prose never carries what a node would not.
pub(crate) fn load_documents(s: &Session<'_>) -> GResult<Documents> {
    let docs_sql = graph_visibility(true, "1", "1", "", false);
    let pages_raw = s.rows(
        &format!(
            "{docs_sql}SELECT * FROM n WHERE type='document_page' ORDER BY id LIMIT {}",
            PAGE_LIMIT + 1
        ),
        vec![],
        node_json,
    )?;
    let truncated = pages_raw.len() > PAGE_LIMIT;
    let nodes: Vec<Value> = pages_raw.into_iter().take(PAGE_LIMIT).collect();
    let body_of = |n: &Value| n["body"].as_str().unwrap_or("").to_owned();
    let mut cited_ids: Vec<String> = Vec::new();
    for n in &nodes {
        for id in parse_citations(&body_of(n)).0 {
            if !cited_ids.contains(&id) {
                cited_ids.push(id);
            }
        }
    }
    let mut cited: HashMap<String, Value> = HashMap::new();
    if !cited_ids.is_empty() {
        let no_docs = graph_visibility(false, "1", "1", "", false);
        for n in s.rows(
            &format!("{no_docs}SELECT * FROM n WHERE id IN (SELECT value FROM json_each(:ids))"),
            vec![(":ids", list(Some(&cited_ids)))],
            node_json,
        )? {
            cited.insert(id_of(&n).to_owned(), n);
        }
    }
    let mut parent_of: HashMap<String, String> = HashMap::new();
    if !nodes.is_empty() {
        let ids: Vec<String> = nodes.iter().map(|n| id_of(n).to_owned()).collect();
        for (f, t) in s.rows(
            &format!(
                "{docs_sql}SELECT from_id, to_id FROM e WHERE type='part_of' AND from_id IN (SELECT value FROM json_each(:ids)) AND to_id IN (SELECT value FROM json_each(:ids))"
            ),
            vec![(":ids", list(Some(&ids)))],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )? {
            parent_of.insert(f, t);
        }
    }

    struct Group {
        pages: Vec<Page>,
        title: Option<String>,
    }
    let mut groups: Vec<(String, Group)> = CORE_DOCUMENTS
        .iter()
        .map(|d| {
            (
                (*d).to_owned(),
                Group {
                    pages: Vec::new(),
                    title: None,
                },
            )
        })
        .collect();
    for node in &nodes {
        let ids = parse_citations(&body_of(node)).0;
        if !s.ctx && ids.iter().any(|id| !cited.contains_key(id)) {
            continue;
        }
        let node_rev = node["graphRevision"].as_i64().unwrap_or(0);
        let (mut citations, mut stale) = (Vec::new(), Vec::new());
        for (i, id) in ids.iter().enumerate() {
            let target = cited.get(id);
            let mut sources: Vec<String> = Vec::new();
            for p in target
                .and_then(|t| t["provenance"].as_array())
                .into_iter()
                .flatten()
            {
                let r = readable_source(p);
                if !sources.contains(&r) {
                    sources.push(r);
                }
            }
            citations.push(json!({
                "number": i + 1,
                "nodeId": id,
                "title": target.map_or("Unavailable node", |t| t["title"].as_str().unwrap_or("")),
                "type": target.map_or(Value::Null, |t| t["type"].clone()),
                "status": target.map_or(Value::Null, |t| t.get("status").cloned().unwrap_or(Value::Null)),
                "sources": sources,
                "available": target.is_some(),
            }));
            match target {
                None => stale.push(json!({"id": id, "title": "Unavailable node", "revised": null})),
                Some(t) if t["graphRevision"].as_i64().unwrap_or(0) > node_rev => {
                    stale.push(json!({"id": id, "title": t["title"], "revised": t["createdAt"]}));
                }
                _ => {}
            }
        }
        let props = &node["properties"];
        let slug = props["document"].as_str().unwrap_or("");
        if slug.is_empty() {
            continue;
        }
        let at = match groups.iter().position(|(s, _)| s == slug) {
            Some(i) => i,
            None => {
                groups.push((
                    slug.to_owned(),
                    Group {
                        pages: Vec::new(),
                        title: None,
                    },
                ));
                groups.len() - 1
            }
        };
        let group = &mut groups[at].1;
        let overview = props["overview"] == true;
        group.pages.push(Page {
            id: id_of(node).to_owned(),
            title: node["title"].as_str().unwrap_or("").to_owned(),
            body: body_of(node),
            order: props["order"].as_f64().map_or(0, |f| f as i64),
            overview,
            graph_revision: node_rev,
            last_written: node["createdAt"].as_str().unwrap_or("").to_owned(),
            parent_id: parent_of.get(id_of(node)).cloned(),
            citations,
            stale,
        });
        if let Some(t) = props["documentTitle"]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            if overview || group.title.is_none() {
                group.title = Some(t.to_owned());
            }
        }
    }

    let mut docs: Vec<Document> = Vec::new();
    for (slug, group) in groups {
        let core = CORE_DOCUMENTS.contains(&slug.as_str());
        if !core && group.pages.is_empty() {
            continue;
        }
        let ids: HashSet<&str> = group.pages.iter().map(|p| p.id.as_str()).collect();
        let top_ids: HashSet<String> = group
            .pages
            .iter()
            .filter(|p| p.parent_id.as_deref().is_none_or(|pid| !ids.contains(pid)))
            .map(|p| p.id.clone())
            .collect();
        let mut pages = group.pages;
        let mut order: Vec<usize> = (0..pages.len()).collect();
        let mut top: Vec<usize> = order
            .iter()
            .copied()
            .filter(|i| top_ids.contains(&pages[*i].id))
            .collect();
        top.sort_by(|a, b| by_order(&pages[*a], &pages[*b]));
        let mut placed: Vec<usize> = Vec::new();
        for t in &top {
            placed.push(*t);
            let mut kids: Vec<usize> = order
                .iter()
                .copied()
                .filter(|i| pages[*i].parent_id.as_deref() == Some(pages[*t].id.as_str()))
                .collect();
            kids.sort_by(|a, b| by_order(&pages[*a], &pages[*b]));
            placed.extend(kids);
        }
        // Pages nested deeper than one level still read: after everything else, in order.
        let mut rest: Vec<usize> = order.drain(..).filter(|i| !placed.contains(i)).collect();
        rest.sort_by(|a, b| by_order(&pages[*a], &pages[*b]));
        placed.extend(rest);
        let top_set: HashSet<usize> = top.iter().copied().collect();
        for i in &placed {
            if top_set.contains(i) {
                pages[*i].parent_id = None;
            }
        }
        let mut slots: Vec<Option<Page>> = pages.into_iter().map(Some).collect();
        let ordered: Vec<Page> = placed.iter().filter_map(|i| slots[*i].take()).collect();
        let title = CORE_TITLES
            .iter()
            .find(|(k, _)| *k == slug)
            .map(|(_, t)| (*t).to_owned())
            .or(group.title)
            .unwrap_or_else(|| slug.clone());
        docs.push(Document {
            slug,
            title,
            core,
            pages: ordered,
        });
    }
    let rank = |d: &Document| {
        if d.core {
            CORE_DOCUMENTS
                .iter()
                .position(|c| *c == d.slug)
                .unwrap_or(99)
        } else {
            99
        }
    };
    docs.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| lc(&a.title).cmp(&lc(&b.title)))
    });
    Ok(Documents { docs, truncated })
}

fn page_ref(p: &Page) -> Value {
    json!({"id": p.id, "title": p.title})
}

fn summary(p: &Page, children: Vec<Value>) -> Value {
    json!({
        "id": p.id, "title": p.title, "order": p.order, "overview": p.overview, "stale": !p.stale.is_empty(),
        "lastWritten": p.last_written, "graphRevision": p.graph_revision, "children": children,
    })
}

fn tree_of(d: &Documents, revision: i64) -> Value {
    let documents: Vec<Value> = d
        .docs
        .iter()
        .map(|doc| {
            let mut pages: Vec<Value> = doc
                .pages
                .iter()
                .filter(|p| p.parent_id.is_none())
                .map(|p| {
                    let kids = doc
                        .pages
                        .iter()
                        .filter(|c| c.parent_id.as_deref() == Some(p.id.as_str()))
                        .map(|c| summary(c, vec![]))
                        .collect();
                    summary(p, kids)
                })
                .collect();
            let mut nested: HashSet<String> = HashSet::new();
            for p in &doc.pages {
                if p.parent_id.is_none() {
                    nested.insert(p.id.clone());
                    for c in doc
                        .pages
                        .iter()
                        .filter(|c| c.parent_id.as_deref() == Some(p.id.as_str()))
                    {
                        nested.insert(c.id.clone());
                    }
                }
            }
            for p in &doc.pages {
                if !nested.contains(&p.id) {
                    pages.push(summary(p, vec![]));
                }
            }
            json!({
                "slug": doc.slug, "title": doc.title, "core": doc.core,
                "stale": doc.pages.iter().any(|p| !p.stale.is_empty()),
                "lastWritten": doc.pages.iter().map(|p| p.last_written.as_str()).max(),
                "pages": pages,
            })
        })
        .collect();
    json!({"revision": revision, "truncated": d.truncated, "documents": documents})
}

fn page_of(docs: &[Document], slug: &str, page_id: &str, revision: i64) -> Option<Value> {
    let doc = docs.iter().find(|d| d.slug == slug)?;
    let i = doc.pages.iter().position(|p| p.id == page_id)?;
    let page = &doc.pages[i];
    let parent = page
        .parent_id
        .as_ref()
        .and_then(|id| doc.pages.iter().find(|p| p.id == *id));
    Some(json!({
        "revision": revision,
        "document": {"slug": doc.slug, "title": doc.title},
        "page": {
            "id": page.id, "title": page.title, "body": page.body, "order": page.order, "overview": page.overview,
            "stale": !page.stale.is_empty(), "lastWritten": page.last_written, "graphRevision": page.graph_revision,
        },
        "citations": page.citations,
        "stale": page.stale,
        "parent": parent.map(page_ref),
        "children": doc.pages.iter().filter(|p| p.parent_id.as_deref() == Some(page.id.as_str())).map(page_ref).collect::<Vec<_>>(),
        "prev": i.checked_sub(1).and_then(|j| doc.pages.get(j)).map(page_ref),
        "next": doc.pages.get(i + 1).map(page_ref),
    }))
}

/// Pages' citations as the serialiser wants them.
fn chunk(title: &str, pages: &[Page]) -> String {
    let mut citations: HashMap<String, MarkdownCitation> = HashMap::new();
    for p in pages {
        for c in &p.citations {
            citations.insert(
                c["nodeId"].as_str().unwrap_or("").to_owned(),
                MarkdownCitation {
                    title: c["title"].as_str().unwrap_or("").to_owned(),
                    sources: c["sources"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect(),
                },
            );
        }
    }
    let md: Vec<MarkdownPage<'_>> = pages
        .iter()
        .map(|p| MarkdownPage {
            title: &p.title,
            body: &p.body,
            level: if p.parent_id.is_some() { 3 } else { 2 },
        })
        .collect();
    serialise_document(Some(title), &md, &citations)
}

fn md_text(v: &str) -> String {
    let mut out = String::new();
    let mut prev_break = false;
    for c in v.chars() {
        if c == '\r' || c == '\n' {
            if !prev_break {
                out.push(' ');
            }
            prev_break = true;
            continue;
        }
        prev_break = false;
        if "\\`*_{}[]<>#|".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn citation(p: &Value) -> String {
    let s = |k: &str| p[k].as_str().unwrap_or("");
    match p["kind"].as_str().unwrap_or("") {
        "repo" => format!(
            "{} @ {}, {}:{}-{}",
            md_text(s("repo")),
            s("commit"),
            md_text(s("path")),
            p["startLine"],
            p["endLine"]
        ),
        "url" => md_text(s("ref")),
        "node" => format!("[node](#node-{})", s("ref")),
        "board_element" => format!(
            "board {}, element {} v{}",
            s("boardId"),
            md_text(s("elementId")),
            p["version"]
        ),
        k => format!("{k}: {}", md_text(s("ref"))),
    }
}

const VIEWS: &[(&str, &[&str])] = &[
    (
        "prd",
        &[
            "requirement",
            "acceptance_criterion",
            "decision",
            "risk",
            "open_issue",
        ],
    ),
    (
        "research",
        &[
            "question",
            "source",
            "excerpt",
            "claim",
            "hypothesis",
            "idea",
        ],
    ),
    (
        "plan",
        &["plan", "milestone", "task", "acceptance_criterion", "risk"],
    ),
    ("handoff", &["handoff_note", "status_update"]),
];

impl Reader<'_> {
    pub fn document_tree(&self) -> GResult<Value> {
        self.read(false, |s| Ok(tree_of(&load_documents(s)?, s.revision)))
    }

    /// One page with resolved citations and staleness; 404 when absent or hidden from this reader.
    pub fn document_page(&self, slug: &str, page_id: &str) -> GResult<Value> {
        let page_id = check_id(page_id)?;
        self.read(false, |s| {
            page_of(&load_documents(s)?.docs, slug, &page_id, s.revision)
                .ok_or_else(|| GraphError::api(404, "not_found", "Page not found"))
        })
    }

    /// A document's readable pages as one Markdown text (`GET .../documents/:slug/export`);
    /// `None` when it has none.
    pub fn export_document(&self, slug: &str) -> GResult<Option<String>> {
        self.read(false, |s| {
            let docs = load_documents(s)?;
            Ok(docs
                .docs
                .iter()
                .find(|d| d.slug == slug && !d.pages.is_empty())
                .map(|d| chunk(&d.title, &d.pages)))
        })
    }

    /// `render_view` of the generated listing of a core document (no written pages).
    pub fn render_view(&self, view: &str, cursor: Option<&str>) -> GResult<Value> {
        let types = VIEWS
            .iter()
            .find(|(v, _)| *v == view)
            .map(|(_, t)| *t)
            .ok_or_else(|| GraphError::api(500, "INTERNAL", "Unknown graph view"))?;
        let result = self.view_page(types, cursor)?;
        let mut markdown = format!(
            "# {}\n\nStructurally checked/applied; not factually verified.\n\nGraph revision: {}\n\n",
            view.to_uppercase(),
            result["revision"]
        );
        let mut truncated = result["truncated"] == true;
        let mut next_cursor: Option<String> = None;
        let edges = result["edges"].as_array().cloned().unwrap_or_default();
        for node in result["nodes"].as_array().into_iter().flatten() {
            let body = node["body"].as_str().unwrap_or("");
            let shortened = body.encode_utf16().count() > 1500;
            truncated |= shortened;
            let nid = id_of(node);
            let mut relationships: Vec<String> = edges
                .iter()
                .filter(|e| e["from"] == nid || e["to"] == nid)
                .map(|e| {
                    let other = if e["from"] == nid {
                        &e["to"]
                    } else {
                        &e["from"]
                    };
                    let amends = if e["type"] == "amends" {
                        format!(
                            " (scope: {}; rationale: {})",
                            md_text(e["properties"]["scope"].as_str().unwrap_or("")),
                            md_text(e["properties"]["rationale"].as_str().unwrap_or(""))
                        )
                    } else {
                        String::new()
                    };
                    let prov = e["provenance"].as_array().filter(|p| !p.is_empty()).map_or(
                        String::new(),
                        |p| {
                            format!(
                                " — {}",
                                p.iter().map(citation).collect::<Vec<_>>().join("; ")
                            )
                        },
                    );
                    format!(
                        "- {}: [node](#node-{}){amends}{prov}",
                        md_text(e["type"].as_str().unwrap_or("")),
                        other.as_str().unwrap_or("")
                    )
                })
                .collect();
            let status = node["status"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map_or(String::new(), |s| format!(" · {}", md_text(s)));
            let sources: Vec<String> = node["provenance"]
                .as_array()
                .into_iter()
                .flatten()
                .map(citation)
                .collect();
            let mut cut = result["incompleteEdges"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == nid));
            let section = loop {
                let mut related = relationships.join("\n");
                if cut {
                    if !related.is_empty() {
                        related.push_str("\n\n");
                    }
                    related.push_str("[Relations truncated; read the node for all of them.]");
                }
                let section = format!(
                    "<a id=\"node-{nid}\"></a>\n## {}\n\nType: {}{status}\n\n{}{}\n\n{related}\n\nSources: {}\n\n",
                    md_text(node["title"].as_str().unwrap_or("")),
                    node["type"].as_str().unwrap_or(""),
                    body.chars().take(1500).collect::<String>(),
                    if shortened { "\n\n[Body truncated; read the node for full content.]" } else { "" },
                    sources.join("; "),
                );
                if markdown.len() + section.len() <= MAX_BYTES {
                    break Some(section);
                }
                // A later section waits for the next page; the first one gives up relation lines.
                if next_cursor.is_some() {
                    break None;
                }
                if relationships.pop().is_none() {
                    return Err(GraphError::api(
                        500,
                        "INTERNAL",
                        "Node citations exceed view budget",
                    ));
                }
                cut = true;
            };
            let Some(section) = section else {
                truncated = true;
                break;
            };
            truncated |= cut;
            markdown.push_str(&section);
            next_cursor = Some(nid.to_owned());
        }
        if truncated {
            markdown.push_str(
                "\n[View truncated; continue with nextCursor or read individual nodes.]\n",
            );
        }
        let mut out =
            json!({"markdown": markdown, "truncated": truncated, "revision": result["revision"]});
        if let (true, Some(c)) = (truncated, next_cursor) {
            out["nextCursor"] = c.into();
        }
        Ok(out)
    }

    /// Any document slug as one Markdown document, paged by page (`cursor` = first page to include).
    /// With no written pages a core document falls back to the generated listing behind a note.
    pub fn render_document(&self, slug: &str, cursor: Option<&str>) -> GResult<Value> {
        let slug_ok = !slug.is_empty()
            && slug
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
        if !slug_ok {
            return Err(GraphError::api(400, "invalid_view", "Unknown view"));
        }
        let (revision, document) = self.read(false, |s| {
            let docs = load_documents(s)?;
            Ok((
                s.revision,
                docs.docs
                    .into_iter()
                    .find(|d| d.slug == slug && !d.pages.is_empty()),
            ))
        })?;
        let Some(doc) = document else {
            if !CORE_DOCUMENTS.contains(&slug) {
                return Err(GraphError::api(404, "not_found", "Document not found"));
            }
            let mut raw = self.render_view(slug, cursor)?;
            raw["markdown"] = format!(
                "{NO_DOCUMENT_NOTE}\n\n{}",
                raw["markdown"].as_str().unwrap_or("")
            )
            .into();
            return Ok(raw);
        };
        let start = match cursor {
            Some(c) => doc
                .pages
                .iter()
                .position(|p| p.id == c.to_ascii_lowercase())
                .ok_or_else(|| {
                    GraphError::api(
                        400,
                        "invalid_cursor",
                        "Cursor is not a page of this document",
                    )
                })?,
            None => 0,
        };
        let mut end = start + 1;
        while end < doc.pages.len() && chunk(&doc.title, &doc.pages[start..=end]).len() <= MAX_BYTES
        {
            end += 1;
        }
        let mut markdown = chunk(&doc.title, &doc.pages[start..end]);
        let mut truncated = end < doc.pages.len();
        if markdown.len() > MAX_BYTES {
            let mut cut = MAX_BYTES;
            while !markdown.is_char_boundary(cut) {
                cut -= 1;
            }
            markdown.truncate(cut);
            markdown.push_str("\n\n[Page truncated; read it through the documents API.]\n");
            truncated = end < doc.pages.len();
        }
        let next = doc.pages.get(end);
        if truncated && next.is_some() {
            markdown.push_str("\n[Document truncated; continue with nextCursor.]\n");
        }
        let mut out = Map::new();
        out.insert("markdown".into(), markdown.into());
        out.insert("truncated".into(), truncated.into());
        if let (true, Some(n)) = (truncated, next) {
            out.insert("nextCursor".into(), n.id.clone().into());
        }
        out.insert("revision".into(), revision.into());
        Ok(Value::Object(out))
    }
}

fn id_of(v: &Value) -> &str {
    v["id"].as_str().unwrap_or("")
}
