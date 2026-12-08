//! PHP. Port of `adapters/php.ts`.

use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::Node;

use super::{children, js_regex, posix, text, ImportFiles};

static PARENS: LazyLock<Regex> = LazyLock::new(|| js_regex(r"(?s)^\((.*)\)$"));
// JS: /^(?:(?:__DIR__|dirname\s*\(\s*__FILE__\s*\))\s*\.\s*)?(["'])([^"'$\\{]+)\1$/
static LITERAL: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(
        r#"^(?:(?:__DIR__|dirname\s*\(\s*__FILE__\s*\))\s*\.\s*)?(?:"([^"'$\\{]+)"|'([^"'$\\{]+)')$"#,
    )
});

/// Methods are public unless marked `private` or `protected`; everything else counts as exported.
pub fn is_exported(node: Node, src: &str) -> bool {
    if node.kind() != "method_declaration" {
        return true;
    }
    let visibility = children(node)
        .into_iter()
        .find(|c| c.kind() == "visibility_modifier")
        .map(|c| text(c, src));
    visibility != Some("private") && visibility != Some("protected")
}

/// `source` is the argument of require/include: `'x.php'`, `__DIR__ . '/x.php'` or the same in
/// parentheses, resolved relative to the including file. shortcut (as in the JS): `use`
/// namespace imports and PSR-4 maps from composer.json are not followed.
pub fn resolve_import(source: &str, from: &str, files: &ImportFiles) -> Option<String> {
    let trimmed = source.trim();
    let text = PARENS.replace(trimmed, "$1");
    let literal = LITERAL.captures(text.trim())?;
    let path = literal.get(1).or_else(|| literal.get(2))?.as_str();
    let target = posix::join(&[&posix::dirname(from), path.trim_start_matches('/')]);
    files.has(&target).then_some(target)
}
