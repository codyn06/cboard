//! Ruby. Port of `adapters/ruby.ts`.

use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::{js_regex, posix, text, ImportFiles};

const VISIBILITY: [&str; 3] = ["public", "private", "protected"];
// JS: /^(require_relative|require)\b\s*\(?\s*(["'])([^"'#\\]+)\2/ (the backreference is an alternation here).
static REQUIRE: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(r#"^(require_relative|require)\b\s*\(?\s*(?:"([^"'#\\]+)"|'([^"'#\\]+)')"#)
});

/// `class A::B` is named `A.B`.
pub fn symbol_name(node: Node, src: &str) -> Option<String> {
    node.child_by_field_name("name")
        .map(|n| text(n, src).replace("::", "."))
}

/// Instance methods are exported unless private or protected: either after a bare `private` /
/// `protected` line in the same body, or wrapped as `private def x`. Classes, modules and
/// singleton methods count as exported. shortcut (as in the JS): `private :name` and
/// `private_class_method` calls are not followed.
pub fn is_exported(node: Node, name: &str, src: &str) -> bool {
    if node.kind() != "method" {
        return true;
    }
    if name == "initialize" {
        return false;
    }
    let wrapper = node
        .parent()
        .filter(|p| p.kind() == "argument_list")
        .and_then(|p| p.parent());
    let wrapped = wrapper
        .and_then(|w| w.child_by_field_name("method"))
        .map(|m| text(m, src));
    if let Some(wrapped) = wrapped.filter(|w| VISIBILITY.contains(w)) {
        return wrapped == "public";
    }
    let mut sibling = node.prev_named_sibling();
    while let Some(s) = sibling {
        if s.kind() == "identifier" && VISIBILITY.contains(&text(s, src)) {
            return text(s, src) == "public";
        }
        sibling = s.prev_named_sibling();
    }
    true
}

/// `source` is the whole call. `require_relative "x"` is relative to the file; `require "x"` only
/// resolves to `lib/x.rb`. Only plain string literals resolve.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Option<String> {
    let call = REQUIRE.captures(source.trim())?;
    let name = call.get(2).or_else(|| call.get(3))?.as_str();
    let file = if name.ends_with(".rb") {
        name.to_string()
    } else {
        format!("{name}.rb")
    };
    let target = if &call[1] == "require_relative" {
        posix::join(&[&posix::dirname(from), &file])
    } else {
        posix::join(&["lib", &file])
    };
    files.has(&target).then_some(target)
}
