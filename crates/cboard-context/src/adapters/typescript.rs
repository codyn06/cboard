//! TypeScript, TSX, JavaScript and JSX. Port of `adapters/typescript.ts`.

use tree_sitter::Node;

use super::{named_children, posix, text, ImportFiles, Use, WalkContext};

/// Relative imports only; `./x.js` may mean `./x.ts`. Unique match among the snapshot's files wins.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Option<String> {
    if !source.starts_with('.') {
        return None;
    }
    let target = posix::normalize(&posix::join(&[&posix::dirname(from), source]));
    let mut candidates = vec![target.clone()];
    for ext in [
        ".ts",
        ".tsx",
        ".js",
        ".jsx",
        "/index.ts",
        "/index.tsx",
        "/index.js",
        "/index.jsx",
    ] {
        candidates.push(format!("{target}{ext}"));
    }
    if let Some(stem) = target.strip_suffix(".js") {
        candidates.push(format!("{stem}.ts"));
        candidates.push(format!("{stem}.tsx"));
    }
    let found: Vec<String> = candidates.into_iter().filter(|p| files.has(p)).collect();
    let first = found.first()?;
    found.iter().all(|p| p == first).then(|| first.clone())
}

/// Same-file name heuristics: calls of plain identifiers, type references, implements clauses.
pub fn uses(node: Node, context: &WalkContext, src: &str) -> Vec<Use> {
    if context.parent == context.file {
        return Vec::new();
    }
    let line = node.start_position().row + 1;
    let mut found = Vec::new();
    if node.kind() == "call_expression" {
        if let Some(target) = node.child_by_field_name("function") {
            if target.kind() == "identifier" {
                found.push(Use {
                    name: text(target, src).to_string(),
                    kind: "calls",
                    line,
                });
            }
        }
    }
    if node.kind() == "type_identifier"
        && node
            .parent()
            .and_then(|p| p.child_by_field_name("name"))
            .map(|n| n.id())
            != Some(node.id())
    {
        found.push(Use {
            name: text(node, src).to_string(),
            kind: "references",
            line,
        });
    }
    if node.kind() == "implements_clause" {
        for target in named_children(node) {
            if target.kind() == "type_identifier" {
                found.push(Use {
                    name: text(target, src).to_string(),
                    kind: "implements",
                    line,
                });
            }
        }
    }
    found
}
