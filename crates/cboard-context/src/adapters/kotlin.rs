//! Kotlin. Port of `adapters/kotlin.ts`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::{children, js_regex, text, Declaration, ImportFiles};

static IMPORT: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^import\s+([0-9A-Za-z_.\x60]+?)(\.\*)?\s*(?:as\s+{W}+)?\s*;?$"));

fn visibility<'s>(node: Node, src: &'s str) -> Option<&'s str> {
    let modifiers = children(node)
        .into_iter()
        .find(|c| c.kind() == "modifiers")?;
    children(modifiers)
        .into_iter()
        .find(|c| c.kind() == "visibility_modifier")
        .map(|c| text(c, src))
}

pub fn declaration(node: Node, src: &str) -> Option<Declaration> {
    let name = text(node.child_by_field_name("name")?, src);
    if name.is_empty() {
        return None;
    }
    let modifiers = children(node).into_iter().find(|c| c.kind() == "modifiers");
    let mut kind = "function";
    if node.kind() == "object_declaration" {
        kind = "object";
    } else if node.kind() == "class_declaration" {
        kind = if children(node).iter().any(|c| c.kind() == "interface") {
            "interface"
        } else if modifiers
            .is_some_and(|m| text(m, src).split(char::is_whitespace).any(|w| w == "enum"))
        {
            "enum"
        } else {
            "class"
        };
    } else if node
        .parent()
        .is_some_and(|p| p.kind() == "class_body" || p.kind() == "enum_class_body")
    {
        kind = "method";
    }
    let access = visibility(node, src);
    Some(Declaration::named(
        name,
        Some(kind),
        access != Some("private") && access != Some("internal"),
    ))
}

/// Kotlin sources are indexed by base name: `a.b.C` is a file ending in `a/b/C.kt`.
pub(super) fn by_base_name(files: &ImportFiles) -> HashMap<String, Vec<String>> {
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    for file in files.list.iter().filter(|f| f.ends_with(".kt")) {
        let base = &file[file.rfind('/').map_or(0, |i| i + 1)..];
        index
            .entry(base.to_string())
            .or_default()
            .push(file.clone());
    }
    index
}

/// `source` is the whole import. `import a.b.C` resolves to the one file ending in `a/b/C.kt`
/// (also `a.b.C.member` through `C.kt`). Star imports, unmatched and ambiguous imports add no edge.
pub fn resolve_import(source: &str, files: &ImportFiles) -> Option<String> {
    let found = IMPORT.captures(source.trim())?;
    if found.get(2).is_some() {
        return None;
    }
    let cleaned = found.get(1).map_or("", |g| g.as_str()).replace('\x60', "");
    let parts: Vec<&str> = cleaned.split('.').collect();
    let index = files.kotlin.get_or_init(|| by_base_name(files));
    for end in (2..=parts.len()).rev() {
        let suffix = format!("{}.kt", parts[..end].join("/"));
        let nested = format!("/{suffix}");
        let base = format!("{}.kt", parts[end - 1]);
        let hits: Vec<&String> = index
            .get(&base)
            .map(|v| {
                v.iter()
                    .filter(|f| **f == suffix || f.ends_with(&nested))
                    .collect()
            })
            .unwrap_or_default();
        match hits.len() {
            1 => return Some(hits[0].clone()),
            0 => {}
            _ => return None,
        }
    }
    None
}
