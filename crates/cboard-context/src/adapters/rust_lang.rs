//! Rust. Port of `adapters/rust.ts`.

use std::collections::HashMap;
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

/// Name in `use` paths and root file (relative to the manifest) of the library a `Cargo.toml` declares.
/// Reads only plain `key = "value"` lines, which is how Cargo writes them.
fn library(manifest: &str) -> Option<(String, String)> {
    let (mut section, mut package, mut lib, mut path) = ("", None, None, None);
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line.split('#').next().unwrap_or("").trim_end();
        } else if let Some((key, value)) = line.split_once('=') {
            let value = value.trim();
            let text = value
                .chars()
                .next()
                .filter(|q| matches!(q, '"' | '\''))
                .and_then(|q| value[1..].split(q).next());
            match (section, key.trim()) {
                ("[package]", "name") => package = text,
                ("[lib]", "name") => lib = text,
                ("[lib]", "path") => path = text,
                _ => {}
            }
        }
    }
    Some((
        lib.or(package)?.replace('-', "_"),
        path.unwrap_or("src/lib.rs").to_string(),
    ))
}

/// Library name -> root file of every crate in the snapshot; None when two crates share the name.
fn crates_by_name(files: &ImportFiles) -> HashMap<String, Option<String>> {
    let mut found = HashMap::new();
    for manifest in files.list {
        if posix::basename(manifest) != "Cargo.toml" {
            continue;
        }
        let Some((name, path)) = files.read(manifest).and_then(library) else {
            continue;
        };
        let root = posix::join(&[&posix::dirname(manifest), &path]);
        if files.has(&root) {
            found
                .entry(name)
                .and_modify(|r| *r = None)
                .or_insert(Some(root));
        }
    }
    found
}

/// `source` is a whole `use` statement, or the name of a `mod foo;`. See the JS for the rules, plus one:
/// a path may start with the name of a crate in this repository. Shortcut (as in the JS): no `#[path]`
/// attributes and no `use a::b` paths through a module `a` of the same file.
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
    let start = match first {
        "crate" => crate_root(from, files),
        "self" | "super" => Some(from.to_string()),
        // A module of this file hides a crate of the same name.
        _ if child(from, first, files).is_some() => None,
        _ => files
            .rust_crates
            .get_or_init(|| crates_by_name(files))
            .get(first)
            .cloned()
            .flatten(),
    };
    let Some(start) = start else {
        return Vec::new();
    };
    // `super` is walked as a segment (each one steps up a module); the others only pick the start.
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
