//! Java. Port of `adapters/java.ts`.

use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::{children, js_regex, text, Declaration, ImportFiles};

static IMPORT: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^import\s+(?:static\s+)?([0-9A-Za-z_.]+)\s*;"));

/// Exported means `public`; interface members are public without saying so.
pub fn declaration(node: Node, src: &str) -> Option<Declaration> {
    let name = text(node.child_by_field_name("name")?, src);
    if name.is_empty() {
        return None;
    }
    let modifiers = children(node).into_iter().find(|c| c.kind() == "modifiers");
    let exported = modifiers.is_some_and(|m| children(m).iter().any(|c| c.kind() == "public"))
        || node.parent().is_some_and(|p| p.kind() == "interface_body");
    Some(Declaration::named(name, None, exported))
}

/// `import a.b.C;` (or `import static a.b.C.m;`, or a nested type `a.b.C.D`) resolves to the one
/// file whose path ends with `a/b/C.java`, under any source root. Wildcard, ambiguous and
/// external imports get no edge.
pub fn resolve_import(source: &str, files: &ImportFiles) -> Option<String> {
    let name = IMPORT.captures(source.trim())?.get(1)?.as_str();
    let parts: Vec<&str> = name.split('.').collect();
    for n in (1..=parts.len()).rev() {
        let suffix = format!("{}.java", parts[..n].join("/"));
        let nested = format!("/{suffix}");
        let matches: Vec<&String> = files
            .list
            .iter()
            .filter(|p| **p == suffix || p.ends_with(&nested))
            .collect();
        match matches.len() {
            1 => return Some(matches[0].clone()),
            0 => {}
            _ => return None,
        }
    }
    None
}
