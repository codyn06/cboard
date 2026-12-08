//! Go. Port of `adapters/go.ts`.

use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::{js_regex, posix, text, Declaration, ImportFiles};

static UPPER: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\p{Lu}"));
static MODULE: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"(?m)^\s*module\s+"?([^\s"]+)"?"#));

/// First descendant (pre-order, the node included) of a type: `descendantsOfType(type)[0]`.
fn first_of_type<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == kind {
            return Some(current);
        }
        let mut cursor = current.walk();
        let children: Vec<Node> = current.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    None
}

/// Methods are named `Type.Method`; exported means the declared name starts with an upper-case letter.
pub fn declaration(node: Node, src: &str) -> Option<Declaration> {
    let name = text(node.child_by_field_name("name")?, src);
    if name.is_empty() {
        return None;
    }
    let exported = UPPER.is_match(name);
    if node.kind() != "method_declaration" {
        return Some(Declaration::named(name, None, exported));
    }
    let receiver = node
        .child_by_field_name("receiver")
        .and_then(|r| first_of_type(r, "type_identifier"));
    let name = match receiver {
        Some(receiver) => format!("{}.{name}", text(receiver, src)),
        None => name.to_string(),
    };
    Some(Declaration::named(name, None, exported))
}

/// Module path declared by the nearest `go.mod` above the file, with the folder holding it.
fn nearest_module(from: &str, files: &ImportFiles) -> Option<(String, String)> {
    let mut dir = posix::dirname(from);
    loop {
        if let Some(text) = files.read(&posix::join(&[&dir, "go.mod"])) {
            if let Some(module) = MODULE.captures(text).and_then(|m| m.get(1)) {
                if !module.as_str().is_empty() {
                    return Some((module.as_str().to_string(), dir));
                }
            }
        }
        if dir == "." {
            return None;
        }
        dir = posix::dirname(&dir);
    }
}

/// An import path under the module path of the nearest `go.mod` names a package folder. The edge
/// goes to every `.go` file of that folder except `_test.go` files. Standard-library and external
/// paths get no edge.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Vec<String> {
    let Some((module, dir)) = nearest_module(from, files) else {
        return Vec::new();
    };
    if source != module && !source.starts_with(&format!("{module}/")) {
        return Vec::new();
    }
    let folder = posix::join(&[&dir, &source[module.len()..]]);
    let mut in_folder: Vec<String> = files
        .list
        .iter()
        .filter(|p| posix::dirname(p) == folder && p.ends_with(".go") && !p.ends_with("_test.go"))
        .cloned()
        .collect();
    in_folder.sort();
    in_folder
}
