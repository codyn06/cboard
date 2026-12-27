//! Unified scene layer (ADR 0004): human-editable content (notebooks, journal, spatial
//! canvas, PDF annotation, design studio) lives in a per-project Loro `scene` tree, separate from
//! the agent-authored knowledge graph. This module holds the pure, storage-free rules: node
//! kinds, which parent a kind may live under, the operation set agents and clients submit, and
//! the `[[wikilink:<id>]]` / `[[cite:<id>]]` link syntax.

use crate::style::StyleSlot;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Every kind of scene node. Serialized with the exact names below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SceneNodeKind {
    NotebookDoc,
    JournalDay,
    JournalEntry,
    RichBlock,
    SpatialCanvas,
    PdfDocument,
    PdfPage,
    InkLayer,
    InkStroke,
    Frame,
    Group,
    VectorPath,
    BooleanOp,
    TextNode,
    ImageNode,
    ComponentMaster,
    ComponentInstance,
    VariantSet,
    /// A repo-backed Markdown file (#312): meta `path` is its canonical repo-relative path
    /// ([`crate::repo_path`]). It holds ink only and is created by the server, never by ops.
    RepoDoc,
}

impl SceneNodeKind {
    pub const ALL: [SceneNodeKind; 19] = [
        Self::NotebookDoc,
        Self::JournalDay,
        Self::JournalEntry,
        Self::RichBlock,
        Self::SpatialCanvas,
        Self::PdfDocument,
        Self::PdfPage,
        Self::InkLayer,
        Self::InkStroke,
        Self::Frame,
        Self::Group,
        Self::VectorPath,
        Self::BooleanOp,
        Self::TextNode,
        Self::ImageNode,
        Self::ComponentMaster,
        Self::ComponentInstance,
        Self::VariantSet,
        Self::RepoDoc,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotebookDoc => "NotebookDoc",
            Self::JournalDay => "JournalDay",
            Self::JournalEntry => "JournalEntry",
            Self::RichBlock => "RichBlock",
            Self::SpatialCanvas => "SpatialCanvas",
            Self::PdfDocument => "PdfDocument",
            Self::PdfPage => "PdfPage",
            Self::InkLayer => "InkLayer",
            Self::InkStroke => "InkStroke",
            Self::Frame => "Frame",
            Self::Group => "Group",
            Self::VectorPath => "VectorPath",
            Self::BooleanOp => "BooleanOp",
            Self::TextNode => "TextNode",
            Self::ImageNode => "ImageNode",
            Self::ComponentMaster => "ComponentMaster",
            Self::ComponentInstance => "ComponentInstance",
            Self::VariantSet => "VariantSet",
            Self::RepoDoc => "RepoDoc",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Kinds whose node carries a Loro text container (`text` in its meta map).
    pub fn has_text(self) -> bool {
        matches!(self, Self::RichBlock | Self::TextNode | Self::JournalEntry)
    }

    /// Whether a node of this kind may sit under `parent` (`None` = a root of the scene forest).
    pub fn allowed_under(self, parent: Option<SceneNodeKind>) -> bool {
        use SceneNodeKind as K;
        let design_container = |p: K| {
            matches!(
                p,
                K::SpatialCanvas | K::Frame | K::Group | K::ComponentMaster | K::PdfPage
            )
        };
        match (self, parent) {
            (K::NotebookDoc | K::JournalDay | K::RepoDoc, None) => true,
            (K::NotebookDoc | K::JournalDay | K::RepoDoc, Some(_)) => false,
            (K::JournalEntry, Some(K::JournalDay)) => true,
            (K::RichBlock, Some(p)) => matches!(
                p,
                K::NotebookDoc | K::JournalEntry | K::RichBlock | K::SpatialCanvas | K::Frame
            ),
            (K::SpatialCanvas, None | Some(K::NotebookDoc)) => true,
            (K::PdfDocument, None | Some(K::NotebookDoc | K::SpatialCanvas)) => true,
            (K::PdfPage, Some(K::PdfDocument)) => true,
            (K::InkLayer, Some(p)) => matches!(
                p,
                K::SpatialCanvas
                    | K::PdfPage
                    | K::NotebookDoc
                    | K::JournalEntry
                    | K::Frame
                    | K::RepoDoc
            ),
            (K::InkStroke, Some(K::InkLayer)) => true,
            (K::Frame | K::Group | K::TextNode | K::ImageNode | K::ComponentInstance, Some(p)) => {
                design_container(p)
            }
            (K::VectorPath | K::BooleanOp, Some(p)) => design_container(p) || p == K::BooleanOp,
            (K::ComponentMaster, None | Some(K::SpatialCanvas | K::VariantSet | K::Frame)) => true,
            (K::VariantSet, None | Some(K::SpatialCanvas | K::Frame)) => true,
            _ => false,
        }
    }
}

/// Block flavours of a `RichBlock` (meta key `block`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RichBlockKind {
    Paragraph,
    Heading,
    Code,
    Math,
    Callout,
    List,
}

impl RichBlockKind {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "paragraph" => Self::Paragraph,
            "heading" => Self::Heading,
            "code" => Self::Code,
            "math" => Self::Math,
            "callout" => Self::Callout,
            "list" => Self::List,
            _ => return None,
        })
    }
}

/// Background template of a notebook page (`SpatialCanvas` meta key `template`, ADR 0004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageTemplate {
    Blank,
    Ruled,
    Grid,
    Dotted,
    Doc,
}

impl PageTemplate {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "blank" => Self::Blank,
            "ruled" => Self::Ruled,
            "grid" => Self::Grid,
            "dotted" => Self::Dotted,
            "doc" => Self::Doc,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blank => "blank",
            Self::Ruled => "ruled",
            Self::Grid => "grid",
            Self::Dotted => "dotted",
            Self::Doc => "doc",
        }
    }
}

/// Default page size in world px (US Letter at 96 dpi).
pub const PAGE_DEFAULT_W: f64 = 816.0;
pub const PAGE_DEFAULT_H: f64 = 1056.0;

/// `SpatialCanvas` meta rules: `template`, when set, is one of [`PageTemplate`].
pub fn check_page_meta(meta: &Map<String, Value>) -> Result<(), SceneError> {
    match meta.get("template") {
        None => Ok(()),
        Some(t) if t.as_str().and_then(PageTemplate::parse).is_some() => Ok(()),
        Some(_) => Err(SceneError::InvalidMeta {
            key: "template".into(),
            reason: "expected blank, ruled, grid, dotted or doc".into(),
        }),
    }
}

/// How a root `NotebookDoc` is listed (#316): handwritten `notebook` or typed `document`.
pub const NOTEBOOK_FORMATS: [&str; 2] = ["notebook", "document"];

/// `NotebookDoc` meta rules: `format`, when set, is one of [`NOTEBOOK_FORMATS`]. Rows written
/// before #316 have none; clients then fall back to the first page's template.
pub fn check_notebook_meta(meta: &Map<String, Value>) -> Result<(), SceneError> {
    match meta.get("format") {
        None => Ok(()),
        Some(f) if f.as_str().is_some_and(|f| NOTEBOOK_FORMATS.contains(&f)) => Ok(()),
        Some(_) => Err(SceneError::InvalidMeta {
            key: "format".into(),
            reason: "expected notebook or document".into(),
        }),
    }
}

/// `RichBlock` meta rule for `level` (#316): a heading's depth, an integer 1 to 3.
pub fn check_block_level(level: &Value) -> Result<(), SceneError> {
    match level.as_u64() {
        Some(1..=3) => Ok(()),
        _ => Err(SceneError::InvalidMeta {
            key: "level".into(),
            reason: "expected 1, 2 or 3".into(),
        }),
    }
}

/// Text marks a `RichBlock` may carry; anything else is rejected.
pub const TEXT_MARKS: [&str; 9] = [
    "bold",
    "italic",
    "underline",
    "strike",
    "code",
    "link",
    "cite",
    "color",
    "highlight",
];

/// Whether `value` is `#rrggbb`: the only form the `color` and `highlight` marks take.
pub fn valid_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Value rules of the text marks that carry one: `color` and `highlight` hold `#rrggbb`, or
/// null to clear. The other marks take any value, as before.
pub fn check_mark_value(key: &str, value: &Value) -> Result<(), SceneError> {
    if !matches!(key, "color" | "highlight") || value.is_null() {
        return Ok(());
    }
    match value.as_str() {
        Some(v) if valid_hex_color(v) => Ok(()),
        _ => Err(SceneError::InvalidMeta {
            key: key.into(),
            reason: "expected a #rrggbb colour".into(),
        }),
    }
}

/// A node reference inside one batch: an existing tree id (`"12@345"`) or `"$name"`, the
/// `client_id` of a node created earlier in the same batch.
pub type NodeRef = String;

/// Upper bound of operations accepted in one `write_scene_ops` call (applied atomically).
pub const MAX_OPS_PER_CALL: usize = 500;

/// Rows one scene read (`GET /v1/projects/:id/scene`) returns at most; past it the read is
/// `truncated` and the clients turn off restructuring (#314: the 11 shell wireframes alone took
/// 1,508 rows under the old 2,000 cap).
pub const MAX_READ_ROWS: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SceneOp {
    Create {
        kind: SceneNodeKind,
        #[serde(default)]
        parent: Option<NodeRef>,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        meta: Map<String, Value>,
        #[serde(default)]
        text: Option<String>,
    },
    Move {
        node: NodeRef,
        #[serde(default)]
        parent: Option<NodeRef>,
        #[serde(default)]
        index: Option<usize>,
    },
    Delete {
        node: NodeRef,
    },
    /// `value: null` removes the key.
    SetMeta {
        node: NodeRef,
        key: String,
        value: Value,
    },
    /// Unicode scalar positions.
    EditText {
        node: NodeRef,
        pos: usize,
        #[serde(default)]
        delete: usize,
        #[serde(default)]
        insert: String,
    },
    Mark {
        node: NodeRef,
        start: usize,
        end: usize,
        key: String,
        value: Value,
    },
    /// Creates or changes a named style ([`crate::style`]); linked layers follow.
    SetStyle {
        name: String,
        value: Value,
    },
    RenameStyle {
        name: String,
        to: String,
    },
    /// Linked layers keep their values.
    DeleteStyle {
        name: String,
    },
    /// Sets the slot's plain value and its link to the style.
    ApplyStyle {
        node: NodeRef,
        slot: StyleSlot,
        name: String,
    },
}

/// Typed scene errors; `code()` is the stable string agents see.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SceneError {
    #[error("too many operations: {0} (limit {MAX_OPS_PER_CALL})")]
    TooManyOps(usize),
    #[error("malformed node id: {0}")]
    MalformedId(String),
    #[error("node not found: {0}")]
    NodeNotFound(String),
    #[error("{child} may not be placed under {parent}")]
    InvalidParent { child: String, parent: String },
    #[error("invalid journal day {0}: expected an existing YYYY-MM-DD date")]
    InvalidJournalDay(String),
    #[error("invalid meta {key}: {reason}")]
    InvalidMeta { key: String, reason: String },
    #[error("node {0} has no text")]
    NotText(String),
    #[error("text range out of bounds on {0}")]
    InvalidRange(String),
    #[error("unknown text mark {0}")]
    UnknownMark(String),
    #[error("duplicate client id {0}")]
    DuplicateClientId(String),
    #[error("protected meta key {0}")]
    ProtectedKey(String),
    /// A `RepoDoc` node, or its `path`, changed through operations: only the server manages them.
    #[error("{0}: RepoDoc nodes and their path are managed by the server")]
    ServerManaged(String),
    #[error("invalid style: {0}")]
    InvalidStyle(String),
    #[error("style not found: {0}")]
    StyleNotFound(String),
    #[error("a component cannot contain itself")]
    ComponentLoop,
    #[error("scene storage error: {0}")]
    Storage(String),
}

impl SceneError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooManyOps(_) => "TOO_MANY_OPS",
            Self::MalformedId(_) => "MALFORMED_ID",
            Self::NodeNotFound(_) => "NODE_NOT_FOUND",
            Self::InvalidParent { .. } => "INVALID_PARENT",
            Self::InvalidJournalDay(_) => "INVALID_JOURNAL_DAY",
            Self::InvalidMeta { .. } => "INVALID_META",
            Self::NotText(_) => "NOT_TEXT",
            Self::InvalidRange(_) => "INVALID_RANGE",
            Self::UnknownMark(_) => "UNKNOWN_MARK",
            Self::DuplicateClientId(_) => "DUPLICATE_CLIENT_ID",
            Self::ProtectedKey(_) => "PROTECTED_KEY",
            Self::ServerManaged(_) => "SERVER_MANAGED",
            Self::InvalidStyle(_) => "INVALID_STYLE",
            Self::StyleNotFound(_) => "STYLE_NOT_FOUND",
            Self::ComponentLoop => "COMPONENT_LOOP",
            Self::Storage(_) => "INTERNAL",
        }
    }
}

/// Meta keys the scene layer owns; `set_meta` may not change them.
pub const PROTECTED_META: [&str; 3] = ["kind", "text", "legacy_id"];

/// `YYYY-MM-DD` naming an existing calendar date.
pub fn valid_journal_day(day: &str) -> bool {
    let b = day.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |r: std::ops::Range<usize>| day[r].parse::<u32>().ok();
    let (Some(y), Some(m), Some(d)) = (num(0..4), num(5..7), num(8..10)) else {
        return false;
    };
    if !day[0..4]
        .bytes()
        .chain(day[5..7].bytes())
        .chain(day[8..10].bytes())
        .all(|c| c.is_ascii_digit())
    {
        return false;
    }
    let Ok(month) = ::time::Month::try_from(m as u8) else {
        return false;
    };
    ::time::Date::from_calendar_date(y as i32, month, d as u8).is_ok()
}

/// A tree node id as Loro prints it: `<counter>@<peer>`.
pub fn valid_node_id(id: &str) -> bool {
    let Some((counter, peer)) = id.split_once('@') else {
        return false;
    };
    !counter.is_empty()
        && !peer.is_empty()
        && counter.len() <= 10
        && peer.len() <= 20
        && counter.bytes().all(|c| c.is_ascii_digit())
        && peer.bytes().all(|c| c.is_ascii_digit())
        && counter.parse::<i32>().is_ok()
        && peer.parse::<u64>().is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    Wiki,
    Cite,
}

impl LinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wiki => "wikilink",
            Self::Cite => "cite",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub kind: LinkKind,
    pub target: String,
    /// Byte offsets of the whole `[[...]]` token.
    pub start: usize,
    pub end: usize,
}

/// Longest accepted link target (graph node ids are UUIDs; scene ids are short).
pub const MAX_LINK_TARGET: usize = 128;

/// Finds `[[wikilink:<id>]]` and `[[cite:<id>]]` tokens. A target is 1..=128 characters with no
/// brackets, pipes, or whitespace other than none at all; malformed and unterminated tokens are
/// ignored, and the innermost `[[` before a match wins (`[[a [[cite:x]]` yields `x`).
pub fn parse_links(text: &str) -> Vec<Link> {
    let mut out = Vec::new();
    let mut i = 0;
    let bytes = text.as_bytes();
    while let Some(off) = text[i..].find("[[") {
        let start = i + off;
        let body_start = start + 2;
        // Innermost opener: if another "[[" starts before the closing "]]", restart there.
        let close = text[body_start..].find("]]").map(|c| body_start + c);
        let reopen = text[body_start..].find("[[").map(|c| body_start + c);
        match (close, reopen) {
            (Some(c), Some(r)) if r < c => {
                i = r;
                continue;
            }
            (None, _) => break,
            _ => {}
        }
        let end = close.unwrap_or(bytes.len());
        let body = &text[body_start..end];
        let parsed = body
            .strip_prefix("wikilink:")
            .map(|t| (LinkKind::Wiki, t))
            .or_else(|| body.strip_prefix("cite:").map(|t| (LinkKind::Cite, t)));
        if let Some((kind, target)) = parsed {
            let ok = !target.is_empty()
                && target.chars().count() <= MAX_LINK_TARGET
                && !target
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '[' | ']' | '|'));
            if ok {
                out.push(Link {
                    kind,
                    target: target.to_owned(),
                    start,
                    end: end + 2,
                });
            }
        }
        i = end + 2;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_marks_take_only_a_hex_colour_or_null() {
        for key in ["color", "highlight"] {
            assert!(TEXT_MARKS.contains(&key));
            for ok in [serde_json::json!("#1a2B3c"), Value::Null] {
                assert!(check_mark_value(key, &ok).is_ok(), "{key} {ok}");
            }
            for bad in ["red", "#fff", "#12345g", "1a2b3c", "#1a2b3c4d"] {
                assert!(
                    check_mark_value(key, &serde_json::json!(bad)).is_err(),
                    "{key} {bad}"
                );
            }
            assert!(check_mark_value(key, &serde_json::json!(true)).is_err());
        }
        // The other marks keep taking any value.
        assert!(check_mark_value("link", &serde_json::json!("https://example.com")).is_ok());
        assert!(check_mark_value("bold", &serde_json::json!(true)).is_ok());
    }

    #[test]
    fn page_template_is_checked_only_when_set() {
        let meta = |v: Value| v.as_object().cloned().unwrap();
        assert!(check_page_meta(&meta(serde_json::json!({"title": "Canvas"}))).is_ok());
        for t in ["blank", "ruled", "grid", "dotted", "doc"] {
            assert!(
                check_page_meta(&meta(serde_json::json!({"template": t}))).is_ok(),
                "{t}"
            );
            assert_eq!(PageTemplate::parse(t).map(PageTemplate::as_str), Some(t));
        }
        for bad in [
            serde_json::json!({"template": "lined"}),
            serde_json::json!({"template": "Doc"}),
            serde_json::json!({"template": 1}),
            serde_json::json!({"template": null}),
        ] {
            let e = check_page_meta(&meta(bad.clone())).unwrap_err();
            assert_eq!(e.code(), "INVALID_META", "{bad}");
        }
    }
    #[test]
    fn notebook_format_is_checked_only_when_set() {
        let meta = |v: Value| v.as_object().cloned().unwrap();
        assert!(check_notebook_meta(&meta(serde_json::json!({"title": "N"}))).is_ok());
        for f in NOTEBOOK_FORMATS {
            assert!(check_notebook_meta(&meta(serde_json::json!({"format": f}))).is_ok());
        }
        for bad in [
            serde_json::json!({"format": "Document"}),
            serde_json::json!({"format": "journal"}),
            serde_json::json!({"format": 1}),
            serde_json::json!({"format": null}),
        ] {
            let e = check_notebook_meta(&meta(bad.clone())).unwrap_err();
            assert_eq!(e.code(), "INVALID_META", "{bad}");
        }
    }
    #[test]
    fn heading_level_is_one_to_three() {
        for ok in [1, 2, 3] {
            assert!(check_block_level(&serde_json::json!(ok)).is_ok());
        }
        for bad in [
            serde_json::json!(0),
            serde_json::json!(4),
            serde_json::json!("1"),
            serde_json::json!(1.5),
        ] {
            assert_eq!(check_block_level(&bad).unwrap_err().code(), "INVALID_META");
        }
    }
    use SceneNodeKind as K;

    #[test]
    fn there_are_nineteen_kinds_and_names_round_trip() {
        assert_eq!(SceneNodeKind::ALL.len(), 19);
        for k in SceneNodeKind::ALL {
            assert_eq!(SceneNodeKind::parse(k.as_str()), Some(k));
            let json = serde_json::to_string(&k).unwrap();
            assert_eq!(json, format!("\"{}\"", k.as_str()));
        }
        assert_eq!(SceneNodeKind::parse("Nope"), None);
    }

    #[test]
    fn parent_rules() {
        assert!(K::JournalDay.allowed_under(None));
        assert!(!K::JournalDay.allowed_under(Some(K::NotebookDoc)));
        assert!(K::JournalEntry.allowed_under(Some(K::JournalDay)));
        assert!(!K::JournalEntry.allowed_under(None));
        assert!(!K::JournalEntry.allowed_under(Some(K::NotebookDoc)));
        assert!(K::InkStroke.allowed_under(Some(K::InkLayer)));
        assert!(!K::InkStroke.allowed_under(Some(K::SpatialCanvas)));
        assert!(K::PdfPage.allowed_under(Some(K::PdfDocument)));
        assert!(!K::PdfPage.allowed_under(Some(K::SpatialCanvas)));
        assert!(K::RichBlock.allowed_under(Some(K::NotebookDoc)));
        assert!(!K::RichBlock.allowed_under(None));
        assert!(K::VectorPath.allowed_under(Some(K::BooleanOp)));
        assert!(K::Frame.allowed_under(Some(K::Frame)));
        assert!(!K::Frame.allowed_under(None));
        assert!(K::RepoDoc.allowed_under(None));
        assert!(!K::RepoDoc.allowed_under(Some(K::NotebookDoc)));
        assert!(!K::RepoDoc.allowed_under(Some(K::RepoDoc)));
        assert!(K::InkLayer.allowed_under(Some(K::RepoDoc)));
        assert!(!K::RichBlock.allowed_under(Some(K::RepoDoc)));
        assert!(!K::InkStroke.allowed_under(Some(K::RepoDoc)));
        // every kind has at least one legal placement
        for k in SceneNodeKind::ALL {
            let some = std::iter::once(None)
                .chain(SceneNodeKind::ALL.into_iter().map(Some))
                .any(|p| k.allowed_under(p));
            assert!(some, "{k:?} has nowhere to live");
        }
    }

    #[test]
    fn journal_days() {
        assert!(valid_journal_day("2026-12-08"));
        assert!(valid_journal_day("2024-02-29"));
        assert!(!valid_journal_day("2025-02-29"));
        assert!(!valid_journal_day("2026-13-01"));
        assert!(!valid_journal_day("2026-1-01"));
        assert!(!valid_journal_day("2026-01-0a"));
        assert!(!valid_journal_day("+026-01-01"));
        assert!(!valid_journal_day(""));
    }

    #[test]
    fn node_ids() {
        assert!(valid_node_id("0@1"));
        assert!(valid_node_id("12@18446744073709551615"));
        assert!(!valid_node_id("12"));
        assert!(!valid_node_id("@1"));
        assert!(!valid_node_id("1@"));
        assert!(!valid_node_id("-1@2"));
        assert!(!valid_node_id("1@2@3"));
        assert!(!valid_node_id("1@99999999999999999999"));
    }

    #[test]
    fn links_basic_and_multiple() {
        let t = "see [[wikilink:abc-1]] and [[cite:019a]] then [[wikilink:x]]";
        let l = parse_links(t);
        assert_eq!(l.len(), 3);
        assert_eq!((l[0].kind, l[0].target.as_str()), (LinkKind::Wiki, "abc-1"));
        assert_eq!(&t[l[0].start..l[0].end], "[[wikilink:abc-1]]");
        assert_eq!((l[1].kind, l[1].target.as_str()), (LinkKind::Cite, "019a"));
        assert_eq!(l[2].target, "x");
    }

    #[test]
    fn links_edge_cases() {
        assert!(parse_links("[[wikilink:]]").is_empty(), "empty id");
        assert!(parse_links("[[wikilink:abc").is_empty(), "unterminated");
        assert!(parse_links("[[other:abc]]").is_empty(), "unknown prefix");
        assert!(parse_links("[[wikilink:a b]]").is_empty(), "whitespace");
        assert!(parse_links("[[wikilink:a|b]]").is_empty(), "pipe");
        let nested = parse_links("[[x [[cite:inner]] y]]");
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].target, "inner");
        let uni = parse_links("[[wikilink:ノード-é]] [[wikilink:a]]");
        assert_eq!(uni.len(), 2);
        assert_eq!(uni[0].target, "ノード-é");
        let long = format!("[[wikilink:{}]]", "a".repeat(129));
        assert!(parse_links(&long).is_empty());
        let ok = format!("[[wikilink:{}]]", "a".repeat(128));
        assert_eq!(parse_links(&ok).len(), 1);
        assert!(parse_links("[[[[[[").is_empty());
        assert!(parse_links("]]]] [[ ]]").is_empty());
    }

    #[test]
    fn ops_deserialize_from_agent_json() {
        let ops: Vec<SceneOp> = serde_json::from_str(
            r#"[{"op":"create","kind":"JournalDay","client_id":"d","meta":{"date":"2026-12-08"}},
                {"op":"create","kind":"JournalEntry","parent":"$d","text":"hi"},
                {"op":"edit_text","node":"1@2","pos":0,"insert":"x"},
                {"op":"mark","node":"1@2","start":0,"end":1,"key":"bold","value":true},
                {"op":"set_meta","node":"1@2","key":"title","value":null},
                {"op":"move","node":"1@2"},
                {"op":"delete","node":"1@2"}]"#,
        )
        .unwrap();
        assert_eq!(ops.len(), 7);
        assert!(serde_json::from_str::<SceneOp>(r#"{"op":"create","kind":"Bogus"}"#).is_err());
    }

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(SceneError::TooManyOps(501).code(), "TOO_MANY_OPS");
        assert_eq!(
            SceneError::NodeNotFound("x".into()).code(),
            "NODE_NOT_FOUND"
        );
        assert_eq!(
            SceneError::ServerManaged("1@1".into()).code(),
            "SERVER_MANAGED"
        );
    }
}
