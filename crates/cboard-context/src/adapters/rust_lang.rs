//! Rust. Port of `adapters/rust.ts`.

use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::{children, js_regex, posix, text, Declaration, ImportFiles};

static TYPE_PATH: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^[0-9A-Za-z_:]+"));
static MOD_NAME: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^{W}+$"));
static USE: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(
        r"^(?:pub(?:\([^)]*\))?\s+)?use\s+(?:::)?([0-9A-Za-z_:]+?)(?:::\s*(\{[^}]*\}|\*)|\s+as\s|\s*;|\s*$)",
    )
});
static MEMBER: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\b{W}+"));

/// Methods of an `impl` block are named `Type.method`; exported means any `pub` / `pub(...)`.
pub fn declaration(node: Node, src: &str) -> Option<Declaration> {
    let name = text(node.child_by_field_name("name")?, src);
    if name.is_empty() {
        return None;
    }
    let exported = children(node)
        .iter()
        .any(|c| c.kind() == "visibility_modifier");
    let implementation = node.parent().and_then(|p| p.parent());
    let Some(implementation) = implementation.filter(|i| i.kind() == "impl_item") else {
        return Some(Declaration::named(name, None, exported));
    };
    let type_text = implementation
        .child_by_field_name("type")
        .map_or("", |t| text(t, src));
    let name = match TYPE_PATH.find(type_text) {
        Some(found) => {
            let ty = found.as_str();
            format!("{}.{name}", ty.rsplit("::").next().unwrap_or(ty))
        }
        None => name.to_string(),
    };
    Some(Declaration::named(name, None, exported))
}

const ROOT_FILES: [&str; 3] = ["lib.rs", "main.rs", "mod.rs"];

/// Folder holding the child modules of a module file (`a.rs` owns `a/`, `mod.rs` and crate roots own their folder).
fn child_dir(file: &str) -> String {
    if ROOT_FILES.contains(&posix::basename(file)) {
        posix::dirname(file)
    } else {
        posix::join(&[&posix::dirname(file), posix::basename_without(file, ".rs")])
    }
}

/// Module file defined by a folder: `dir.rs`, `dir/mod.rs`, or the crate root when `dir` is `src`.
fn module_of_dir(dir: &str, files: &ImportFiles) -> Option<String> {
    std::iter::once(format!("{dir}.rs"))
        .chain(ROOT_FILES.iter().map(|f| posix::join(&[dir, f])))
        .find(|p| files.has(p))
}

fn child(file: &str, name: &str, files: &ImportFiles) -> Option<String> {
    let dir = child_dir(file);
    [format!("{name}.rs"), posix::join(&[name, "mod.rs"])]
        .iter()
        .map(|p| posix::join(&[&dir, p]))
        .find(|p| files.has(p))
}

fn parent(file: &str, files: &ImportFiles) -> Option<String> {
    let dir = if ROOT_FILES.contains(&posix::basename(file)) {
        posix::dirname(&posix::dirname(file))
    } else {
        posix::dirname(file)
    };
    module_of_dir(&dir, files)
}

/// `src/lib.rs` or `src/main.rs` of the crate whose `Cargo.toml` is nearest above the file.
fn crate_root(from: &str, files: &ImportFiles) -> Option<String> {
    let mut dir = posix::dirname(from);
    loop {
        if files.has(&posix::join(&[&dir, "Cargo.toml"])) {
            return ["lib.rs", "main.rs"]
                .iter()
                .map(|f| posix::join(&[&dir, "src", f]))
                .find(|p| files.has(p));
        }
        if dir == "." {
            return None;
        }
        dir = posix::dirname(&dir);
    }
}

/// `source` is a whole `use` statement, or the name of a `mod foo;`. See the JS for the rules;
/// shortcut (as in the JS): no `#[path]` attributes and no 2015-style `use a::b` paths.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Vec<String> {
    let text = source.trim();
    if MOD_NAME.is_match(text) {
        return child(from, text, files).into_iter().collect();
    }
    let found = USE.captures(text);
    let path = found
        .as_ref()
        .and_then(|m| m.get(1))
        .map_or("", |g| g.as_str());
    let list = found.as_ref().and_then(|m| m.get(2)).map(|g| g.as_str());
    let mut segments = path.split("::");
    let first = segments.next().unwrap_or("");
    let rest: Vec<&str> = segments.collect();
    if !["crate", "self", "super"].contains(&first) {
        return Vec::new();
    }
    let start = if first == "crate" {
        crate_root(from, files)
    } else {
        Some(from.to_string())
    };
    let Some(start) = start else {
        return Vec::new();
    };
    // `super` is walked as a segment (each one steps up a module); `crate` and `self` only pick the start.
    let walked: Vec<&str> = if first == "super" {
        std::iter::once(first).chain(rest).collect()
    } else {
        rest
    };
    walk(&start, &walked, list, from, files)
}

fn walk(
    start: &str,
    segments: &[&str],
    list: Option<&str>,
    from: &str,
    files: &ImportFiles,
) -> Vec<String> {
    let mut current = start.to_string();
    for segment in segments {
        if *segment == "super" {
            match parent(&current, files) {
                Some(up) => current = up,
                None => return Vec::new(),
            }
            continue;
        }
        match child(&current, segment, files) {
            Some(next) => current = next,
            None => break,
        }
    }
    let members: Vec<String> = list
        .map(|l| {
            MEMBER
                .find_iter(l)
                .filter_map(|m| child(&current, m.as_str(), files))
                .collect()
        })
        .unwrap_or_default();
    let targets = if members.is_empty() {
        vec![current]
    } else {
        members
    };
    targets.into_iter().filter(|p| p != from).collect()
}
