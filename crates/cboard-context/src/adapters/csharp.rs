//! C#. Port of `adapters/csharp.ts`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::{children, js_regex, text, Declaration, ImportFiles};

static USING: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(
        r"^(?:global\s+)?using\s+(static\s+)?(?:{W}+\s*=\s*)?(?:global::)?([0-9A-Za-z_.]+)\s*;",
    )
});
static ALIAS: LazyLock<Regex> = LazyLock::new(|| js_regex(r"using\s+{W}+\s*="));
static NAMESPACE: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"(?m)^\s*namespace\s+([0-9A-Za-z_.]+)"));

/// Exported means `public`; interface members are public without saying so.
pub fn declaration(node: Node, src: &str) -> Option<Declaration> {
    let name = text(node.child_by_field_name("name")?, src);
    if name.is_empty() {
        return None;
    }
    let exported = children(node)
        .iter()
        .any(|c| c.kind() == "modifier" && text(*c, src) == "public")
        || node
            .parent()
            .and_then(|p| p.parent())
            .is_some_and(|p| p.kind() == "interface_declaration");
    Some(Declaration::named(name, None, exported))
}

/// Namespace name to the files declaring it.
fn namespaces(files: &ImportFiles) -> HashMap<String, Vec<String>> {
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    let mut sorted: Vec<&String> = files.list.iter().collect();
    sorted.sort();
    for path in sorted.into_iter().filter(|p| p.ends_with(".cs")) {
        let text = files.read(path).unwrap_or("");
        for found in NAMESPACE.captures_iter(text) {
            let name = found.get(1).map_or("", |g| g.as_str());
            index
                .entry(name.to_string())
                .or_default()
                .push(path.clone());
        }
    }
    index
}

/// `using A.B;` names a namespace, not a file: the edge goes to every `.cs` file that declares
/// `namespace A.B`, excluding the importing file. For `using static A.B.T;` and
/// `using X = A.B.T;` the namespace is tried as written and then without its last segment.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Vec<String> {
    let Some(parsed) = USING.captures(source.trim()) else {
        return Vec::new();
    };
    let name = parsed.get(2).map_or("", |g| g.as_str());
    let index = files.csharp.get_or_init(|| namespaces(files));
    let outer = name.rfind('.').map(|i| &name[..i]);
    let candidates: Vec<Option<&str>> = if parsed.get(1).is_some() || ALIAS.is_match(source) {
        vec![Some(name), outer]
    } else {
        vec![Some(name)]
    };
    let mut targets: Vec<String> = Vec::new();
    for ns in candidates.into_iter().flatten().filter(|ns| !ns.is_empty()) {
        for path in index.get(ns).into_iter().flatten() {
            if !targets.contains(path) {
                targets.push(path.clone());
            }
        }
    }
    targets.retain(|p| p != from);
    targets
}
