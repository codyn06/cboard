//! C and C++. Port of `adapters/c-family.ts`. shortcut (as in the JS): `.h` always maps to C, so
//! a C++ header is parsed with the C grammar and one with classes is flagged parseError.

use tree_sitter::Node;

use super::{children, posix, text, Declaration, ImportFiles};

/// Parents that make a declaration file-level (or a class member); anything else is a local.
const CONTAINERS: [&str; 9] = [
    "translation_unit",
    "declaration_list",
    "field_declaration_list",
    "preproc_if",
    "preproc_ifdef",
    "preproc_else",
    "preproc_elif",
    "template_declaration",
    "linkage_specification",
];

fn kind_of(node_type: &str) -> Option<&'static str> {
    Some(match node_type {
        "struct_specifier" => "struct",
        "union_specifier" => "union",
        "enum_specifier" => "enum",
        "class_specifier" => "class",
        "type_definition" | "alias_declaration" => "typedef",
        "namespace_definition" => "namespace",
        _ => return None,
    })
}

/// Innermost name of a declarator chain, and whether the chain passes a function declarator.
fn declarator<'s>(node: Option<Node>, src: &'s str) -> (Option<&'s str>, bool) {
    let mut current = node;
    let mut is_function = false;
    while let Some(node) = current {
        if node.kind() == "function_declarator" {
            is_function = true;
        }
        let next = node.child_by_field_name("declarator").or_else(|| {
            (node.kind() == "parenthesized_declarator")
                .then(|| node.named_child(0))
                .flatten()
        });
        match next {
            Some(next) => current = Some(next),
            None => break,
        }
    }
    (current.map(|n| text(n, src)), is_function)
}

/// `Class::method` is named `Class.method`, like the qualified names of the other adapters.
fn tidy(name: &str) -> String {
    let compact: String = name.chars().filter(|c| !c.is_whitespace()).collect();
    compact
        .strip_prefix("::")
        .unwrap_or(&compact)
        .replace("::", ".")
}

fn is_static(node: Node, src: &str) -> bool {
    children(node)
        .iter()
        .any(|c| c.kind() == "storage_class_specifier" && text(*c, src) == "static")
}

/// Empty name = not a symbol (a local, a variable, a `struct` that a typedef already names).
/// Exported = not `static` at file scope; methods and types count as exported.
pub fn declaration(node: Node, src: &str) -> Declaration {
    let Some(parent) = node.parent().filter(|p| CONTAINERS.contains(&p.kind())) else {
        return Declaration::none();
    };
    let member = parent.kind() == "field_declaration_list";
    let mut kind = kind_of(node.kind()).unwrap_or("function");
    let name = if node.kind() == "function_definition" || node.kind() == "declaration" {
        let (name, is_function) = declarator(node.child_by_field_name("declarator"), src);
        // Prototypes are only kept when they are not class members (the class lists its own).
        if !is_function || (node.kind() == "declaration" && member) {
            return Declaration::none();
        }
        kind = if member { "method" } else { "function" };
        name
    } else if node.kind() == "type_definition" {
        declarator(node.child_by_field_name("declarator"), src).0
    } else {
        node.child_by_field_name("name").map(|n| text(n, src))
    };
    match name.filter(|n| !n.is_empty()) {
        Some(name) => Declaration::named(tidy(name), Some(kind), member || !is_static(node, src)),
        None => Declaration::none(),
    }
}

/// `#include "x.h"`: next to the including file, then from the repository root, then `include/`.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Option<String> {
    [
        posix::join(&[&posix::dirname(from), source]),
        posix::normalize(source),
        posix::join(&["include", source]),
    ]
    .into_iter()
    .find(|candidate| files.has(candidate))
}
