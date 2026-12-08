//! Python. Port of `adapters/python.ts`.

use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::{js_regex, posix, text, Declaration, ImportFiles};

/// Name, kind and exported flag of a def/class, or of a decorated one (named after what it wraps).
pub fn declaration(node: Node, src: &str) -> Option<Declaration> {
    let inner = if node.kind() == "decorated_definition" {
        node.child_by_field_name("definition")?
    } else {
        node
    };
    let name = text(inner.child_by_field_name("name")?, src);
    if name.is_empty() {
        return None;
    }
    // A leading underscore marks a private name; dunders (`__init__`) count as exported.
    let dunder =
        name.len() >= 4 && name.starts_with("__") && name.ends_with("__") && !name.contains('\n');
    Some(Declaration::named(
        name,
        Some(inner.kind()),
        !name.starts_with('_') || dunder,
    ))
}

static COMMENT: LazyLock<Regex> = LazyLock::new(|| js_regex("(?m)#.*$"));
static WORD: LazyLock<Regex> = LazyLock::new(|| js_regex("[0-9A-Za-z_.]+"));
static FROM: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"(?s)^from\s+(\.*)([0-9A-Za-z_.]*)\s+import\s+(.*)$"));
static PLAIN: LazyLock<Regex> = LazyLock::new(|| js_regex(r"(?s)^import\s+(.*)$"));

/// Imported names of a `from x import a as b, (c)` tail or of an `import a.b as c, d` list.
fn names(text: &str) -> Vec<String> {
    let cleaned = COMMENT.replace_all(text, "");
    let cleaned: String = cleaned
        .chars()
        .map(|c| {
            if matches!(c, '(' | ')' | '\\') {
                ' '
            } else {
                c
            }
        })
        .collect();
    cleaned
        .split(',')
        .filter_map(|part| WORD.find(part).map(|m| m.as_str().to_string()))
        .collect()
}

/// Directory ("" or "src") holding the package that a dotted name starts with, if any.
fn absolute_root(dotted: &str, files: &ImportFiles) -> Option<&'static str> {
    let first = dotted.split('.').next().unwrap_or("");
    ["", "src"]
        .into_iter()
        .find(|root| files.has(&posix::join(&[root, first, "__init__.py"])))
}

fn module(stem: &str, files: &ImportFiles) -> Option<String> {
    [format!("{stem}.py"), posix::join(&[stem, "__init__.py"])]
        .into_iter()
        .find(|p| files.has(p))
}

/// `source` is the whole import statement. Relative imports resolve against the importing file's
/// package; absolute ones only into packages (folders with `__init__.py`) under the repo root or
/// `src/`. shortcut (as in the JS): a statement with several names yields one edge (the first
/// that resolves), and a `from` import never resolves `__init__.py` re-exports of a name.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Option<String> {
    let text = source.trim();
    if let Some(m) = FROM.captures(text) {
        let dots = m.get(1).map_or("", |g| g.as_str());
        let dotted = m.get(2).map_or("", |g| g.as_str());
        let imported = m.get(3).map_or("", |g| g.as_str());
        let root = if dots.is_empty() {
            absolute_root(dotted, files)?.to_string()
        } else {
            let mut root = posix::dirname(from);
            for _ in 1..dots.len() {
                root = posix::dirname(&root);
            }
            root
        };
        let package = posix::join(&[&root, &dotted.replace('.', "/")]);
        for name in names(imported) {
            if let Some(submodule) = module(&posix::join(&[&package, &name]), files) {
                return Some(submodule);
            }
        }
        if !dotted.is_empty() {
            return module(&package, files);
        }
        let init = posix::join(&[&package, "__init__.py"]);
        return files.has(&init).then_some(init);
    }
    let list = PLAIN
        .captures(text)
        .and_then(|m| m.get(1))
        .map_or("", |g| g.as_str());
    for name in names(list) {
        let Some(root) = absolute_root(&name, files) else {
            continue;
        };
        if let Some(target) = module(&posix::join(&[root, &name.replace('.', "/")]), files) {
            return Some(target);
        }
    }
    None
}
