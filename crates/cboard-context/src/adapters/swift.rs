//! Swift. Port of `adapters/swift.ts`. Swift resolves files by module, not by path, so there is
//! no import resolution: imports add no edges. An extension is named after the type it extends,
//! so it merges with that type's symbol in the same file.

use tree_sitter::Node;

use super::{children, text, Declaration};

const KEYWORDS: [&str; 5] = ["class", "struct", "enum", "actor", "extension"];

fn access<'s>(node: Node, src: &'s str) -> Option<&'s str> {
    let modifiers = children(node)
        .into_iter()
        .find(|c| c.kind() == "modifiers")?;
    children(modifiers)
        .into_iter()
        .find(|c| c.kind() == "visibility_modifier")
        .map(|c| text(c, src))
}

/// Exported = `public` or `open`. Without a modifier, members of a protocol or of an extension
/// take the access of their enclosing declaration; everything else is internal.
fn exported(node: Node, src: &str) -> bool {
    if let Some(own) = access(node, src).filter(|a| !a.is_empty()) {
        return own == "public" || own == "open";
    }
    match node.parent().and_then(|p| p.parent()) {
        Some(owner)
            if owner.kind() == "protocol_declaration"
                || (owner.kind() == "class_declaration"
                    && children(owner).iter().any(|c| c.kind() == "extension")) =>
        {
            exported(owner, src)
        }
        _ => false,
    }
}

pub fn declaration(node: Node, src: &str) -> Option<Declaration> {
    let name: String = text(node.child_by_field_name("name")?, src)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if name.is_empty() {
        return None;
    }
    let mut kind = "function";
    if node.kind() == "protocol_declaration" {
        kind = "protocol";
    } else if node.kind() == "class_declaration" {
        kind = children(node)
            .into_iter()
            .find(|c| !c.is_named() && KEYWORDS.contains(&c.kind()))
            .map_or("class", |c| c.kind());
    } else if node.parent().is_some_and(|p| p.kind().ends_with("_body")) {
        kind = "method";
    }
    Some(Declaration::named(name, Some(kind), exported(node, src)))
}
