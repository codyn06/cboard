//! Per-language tree-sitter adapters (symbols and imports).
//! Port of `packages/code-context/src/adapters/`.
//!
//! Every grammar is a native crates.io grammar crate (no WASM). The queries are the JS package's
//! `queries/<dir>/*.scm`, copied unchanged into `crates/cboard-context/queries/` and embedded.

mod bash;
mod c_family;
mod csharp;
mod go;
mod java;
mod kotlin;
mod lua_family;
mod php;
pub mod posix;
mod python;
mod ruby;
mod rust_lang;
mod swift;
mod typescript;

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use tree_sitter::{Language, Node, Parser, Query, QueryCursor, StreamingIterator};

/// One adapter per parsed language (`jsx` shares the JavaScript adapter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Adapter {
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Luau,
    Lua,
    Go,
    Rust,
    Java,
    CSharp,
    C,
    Cpp,
    Ruby,
    Php,
    Shell,
    Kotlin,
    Swift,
}

/// The language names that have an adapter, in the JS registry order.
pub const PARSED_LANGUAGES: &[&str] = &[
    "typescript",
    "tsx",
    "javascript",
    "jsx",
    "python",
    "luau",
    "lua",
    "go",
    "rust",
    "java",
    "csharp",
    "c",
    "cpp",
    "ruby",
    "php",
    "shell",
    "kotlin",
    "swift",
];

/// The adapter for a language name (the values of the table in languages.rs).
pub fn adapter_for(language: &str) -> Option<Adapter> {
    Some(match language {
        "typescript" => Adapter::TypeScript,
        "tsx" => Adapter::Tsx,
        "javascript" | "jsx" => Adapter::JavaScript,
        "python" => Adapter::Python,
        "luau" => Adapter::Luau,
        "lua" => Adapter::Lua,
        "go" => Adapter::Go,
        "rust" => Adapter::Rust,
        "java" => Adapter::Java,
        "csharp" => Adapter::CSharp,
        "c" => Adapter::C,
        "cpp" => Adapter::Cpp,
        "ruby" => Adapter::Ruby,
        "php" => Adapter::Php,
        "shell" => Adapter::Shell,
        "kotlin" => Adapter::Kotlin,
        "swift" => Adapter::Swift,
        _ => return None,
    })
}

/// A declaration's name, and optionally its kind and exported flag (the JS `declaration` hook).
/// An empty name means "not a symbol".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    pub name: String,
    pub kind: Option<String>,
    pub exported: Option<bool>,
}

impl Declaration {
    fn named(name: impl Into<String>, kind: Option<&str>, exported: bool) -> Self {
        Self {
            name: name.into(),
            kind: kind.map(str::to_string),
            exported: Some(exported),
        }
    }
    fn none() -> Self {
        Self {
            name: String::new(),
            kind: None,
            exported: None,
        }
    }
}

/// A same-file name use found by an adapter heuristic; resolved to an inferred edge after parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    pub name: String,
    pub kind: &'static str,
    pub line: usize,
}

/// Where the walk is when it hands a node to an adapter heuristic.
pub struct WalkContext<'a> {
    /// Graph key of the enclosing file.
    pub file: &'a str,
    /// Graph key of the nearest enclosing symbol, or `file` at top level.
    pub parent: &'a str,
}

/// An import statement found by the adapter's import query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportMatch {
    /// Module specifier (quotes stripped for `@source.string` captures).
    pub source: String,
    /// Start line (1-based) of the whole statement.
    pub line: usize,
}

/// The snapshot's files as import resolution sees them, with the per-snapshot indexes the JS
/// cached in WeakMaps keyed by the file set.
pub struct ImportFiles<'a> {
    /// Files in snapshot order (the JS Set's insertion order).
    pub list: &'a [String],
    set: HashSet<&'a str>,
    texts: HashMap<&'a str, &'a str>,
    kotlin: OnceCell<HashMap<String, Vec<String>>>,
    csharp: OnceCell<HashMap<String, Vec<String>>>,
    rojo: OnceCell<lua_family::RojoMap>,
    rust_crates: OnceCell<HashMap<String, Option<String>>>,
}

impl<'a> ImportFiles<'a> {
    /// `texts` holds the text of every loaded file and of manifests such as `go.mod`.
    pub fn new(list: &'a [String], texts: HashMap<&'a str, &'a str>) -> Self {
        Self {
            list,
            set: list.iter().map(String::as_str).collect(),
            texts,
            kotlin: OnceCell::new(),
            csharp: OnceCell::new(),
            rojo: OnceCell::new(),
            rust_crates: OnceCell::new(),
        }
    }
    pub fn has(&self, path: &str) -> bool {
        self.set.contains(path)
    }
    pub fn read(&self, path: &str) -> Option<&'a str> {
        self.texts.get(path).copied()
    }
}

/// Text of a node (`node.text`).
pub(crate) fn text<'s>(node: Node, src: &'s str) -> &'s str {
    src.get(node.byte_range()).unwrap_or("")
}

/// `node.children` (named and anonymous).
pub(crate) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// `node.namedChildren`.
pub(crate) fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

/// The grammar and query errors that stop an extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterError {
    Grammar(String),
    Query(String),
}

impl std::fmt::Display for AdapterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Grammar(name) => write!(
                f,
                "Cannot load {name} grammar; installed grammar/runtime ABI must be compatible"
            ),
            Self::Query(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for AdapterError {}

macro_rules! queries {
    ($dir:literal) => {
        (
            include_str!(concat!("../../queries/", $dir, "/symbols.scm")),
            include_str!(concat!("../../queries/", $dir, "/imports.scm")),
        )
    };
}

impl Adapter {
    /// The grammar name used in messages (the JS grammar source name).
    pub fn grammar_name(self) -> &'static str {
        match self {
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Luau => "luau",
            Self::Lua => "lua",
            Self::Go => "go",
            Self::Rust => "rust",
            Self::Java => "java",
            Self::CSharp => "c-sharp",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Ruby => "ruby",
            Self::Php => "php",
            Self::Shell => "bash",
            Self::Kotlin => "kotlin",
            Self::Swift => "swift",
        }
    }

    pub fn language(self) -> Language {
        match self {
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Luau => tree_sitter_luau::LANGUAGE.into(),
            Self::Lua => tree_sitter_lua::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::Ruby => tree_sitter_ruby::LANGUAGE.into(),
            Self::Php => tree_sitter_php::LANGUAGE_PHP.into(),
            Self::Shell => tree_sitter_bash::LANGUAGE.into(),
            Self::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
            Self::Swift => tree_sitter_swift::LANGUAGE.into(),
        }
    }

    /// `(symbols.scm, imports.scm)` of the adapter's query directory.
    pub fn queries(self) -> (&'static str, &'static str) {
        match self {
            Self::TypeScript | Self::Tsx => queries!("typescript"),
            Self::JavaScript => queries!("javascript"),
            Self::Python => queries!("python"),
            Self::Luau => queries!("luau"),
            Self::Lua => queries!("lua"),
            Self::Go => queries!("go"),
            Self::Rust => queries!("rust"),
            Self::Java => queries!("java"),
            Self::CSharp => queries!("csharp"),
            Self::C => queries!("c"),
            Self::Cpp => queries!("cpp"),
            Self::Ruby => queries!("ruby"),
            Self::Php => queries!("php"),
            Self::Shell => queries!("bash"),
            Self::Kotlin => queries!("kotlin"),
            Self::Swift => queries!("swift"),
        }
    }

    /// Names a captured declaration and/or overrides its kind and exported flag.
    pub fn declaration(self, node: Node, src: &str) -> Option<Declaration> {
        match self {
            Self::Python => python::declaration(node, src),
            Self::Go => go::declaration(node, src),
            Self::Rust => rust_lang::declaration(node, src),
            Self::Java => java::declaration(node, src),
            Self::CSharp => csharp::declaration(node, src),
            Self::C | Self::Cpp => Some(c_family::declaration(node, src)),
            Self::Kotlin => kotlin::declaration(node, src),
            Self::Swift => swift::declaration(node, src),
            _ => None,
        }
    }

    /// Symbol name when the declaration has no `name` field.
    pub fn symbol_name(self, node: Node, src: &str) -> Option<String> {
        match self {
            Self::Ruby => ruby::symbol_name(node, src),
            Self::Lua | Self::Luau => lua_family::symbol_name(node, src),
            _ => None,
        }
    }

    /// The language's own export rule; `None` when the adapter has none.
    pub fn is_exported(self, node: Node, name: &str, src: &str) -> Option<bool> {
        match self {
            Self::Ruby => Some(ruby::is_exported(node, name, src)),
            Self::Php => Some(php::is_exported(node, src)),
            Self::Shell => Some(true),
            Self::Lua | Self::Luau => Some(lua_family::is_exported(node, name, src)),
            _ => None,
        }
    }

    /// Extra per-node heuristics (calls, references, implements); they become inferred edges.
    pub fn uses(self, node: Node, context: &WalkContext, src: &str) -> Vec<Use> {
        match self {
            Self::TypeScript | Self::Tsx | Self::JavaScript => typescript::uses(node, context, src),
            _ => Vec::new(),
        }
    }

    /// Files of the snapshot an import statement names (empty: no edge).
    pub fn resolve_import(self, source: &str, from: &str, files: &ImportFiles) -> Vec<String> {
        let one = |found: Option<String>| found.into_iter().collect();
        match self {
            Self::TypeScript | Self::Tsx | Self::JavaScript => {
                one(typescript::resolve_import(source, from, files))
            }
            Self::Python => one(python::resolve_import(source, from, files)),
            Self::Go => go::resolve_import(source, from, files),
            Self::Rust => rust_lang::resolve_import(source, from, files),
            Self::Java => one(java::resolve_import(source, files)),
            Self::CSharp => csharp::resolve_import(source, from, files),
            Self::C | Self::Cpp => one(c_family::resolve_import(source, from, files)),
            Self::Ruby => one(ruby::resolve_import(source, from, files)),
            Self::Php => one(php::resolve_import(source, from, files)),
            Self::Shell => one(bash::resolve_import(source, from, files)),
            Self::Kotlin => one(kotlin::resolve_import(source, files)),
            // Swift resolves files by module, not by path: imports add no edges.
            Self::Swift => Vec::new(),
            Self::Lua => one(lua_family::resolve_import(source, from, files, true)),
            Self::Luau => one(lua_family::resolve_import(source, from, files, false)),
        }
    }

    /// A parser plus the adapter's compiled queries, ready to run on files.
    pub fn open(self) -> Result<OpenAdapter, AdapterError> {
        let language = self.language();
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .map_err(|_| AdapterError::Grammar(self.grammar_name().to_string()))?;
        let (symbols, imports) = self.queries();
        let compile = |source: &str, file: &str| {
            Query::new(&language, source).map_err(|e| {
                AdapterError::Query(format!(
                    "Cannot compile queries/{}/{file} for the {} grammar: {e}",
                    self.query_dir(),
                    self.grammar_name()
                ))
            })
        };
        Ok(OpenAdapter {
            adapter: self,
            parser,
            symbols: compile(symbols, "symbols.scm")?,
            imports: compile(imports, "imports.scm")?,
        })
    }

    fn query_dir(self) -> &'static str {
        match self {
            Self::TypeScript | Self::Tsx => "typescript",
            Self::Shell => "bash",
            Self::CSharp => "csharp",
            other => other.grammar_name(),
        }
    }
}

/// An adapter with its parser and compiled queries.
pub struct OpenAdapter {
    pub adapter: Adapter,
    pub parser: Parser,
    symbols: Query,
    imports: Query,
}

impl OpenAdapter {
    /// Declaration nodes by node id: kind is `Some("function")` / `Some("type")` for those
    /// captures, `None` for `@symbol` (the node type or the adapter's kind).
    pub fn symbol_nodes(&self, root: Node, src: &str) -> HashMap<usize, Option<&'static str>> {
        let names = self.symbols.capture_names();
        let mut found = HashMap::new();
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&self.symbols, root, src.as_bytes());
        while let Some(m) = matches.next() {
            for capture in m.captures() {
                match names[capture.index as usize] {
                    "symbol" => {
                        found.insert(capture.node.id(), None);
                    }
                    "function" => {
                        found.insert(capture.node.id(), Some("function"));
                    }
                    "type" => {
                        found.insert(capture.node.id(), Some("type"));
                    }
                    _ => {}
                }
            }
        }
        found
    }

    /// Import statements by node id.
    pub fn import_nodes(&self, root: Node, src: &str) -> HashMap<usize, ImportMatch> {
        let names = self.imports.capture_names();
        let mut found = HashMap::new();
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&self.imports, root, src.as_bytes());
        while let Some(m) = matches.next() {
            let statement = m
                .captures()
                .iter()
                .find(|c| names[c.index as usize] == "import");
            let captured = m
                .captures()
                .iter()
                .find(|c| names[c.index as usize].starts_with("source"));
            let (Some(statement), Some(captured)) = (statement, captured) else {
                continue;
            };
            let raw = text(captured.node, src);
            let source = if names[captured.index as usize] == "source.string" {
                js_slice_inner(raw)
            } else {
                raw.to_string()
            };
            found.insert(
                statement.node.id(),
                ImportMatch {
                    source,
                    line: statement.node.start_position().row + 1,
                },
            );
        }
        found
    }
}

/// `text.slice(1, -1)`.
fn js_slice_inner(text: &str) -> String {
    let mut chars = text.chars();
    chars.next();
    chars.next_back();
    chars.as_str().to_string()
}

/// JS `\w` (ASCII word characters) for the ported regular expressions.
pub(crate) const W: &str = "[0-9A-Za-z_]";

/// Builds a regex from a pattern written with `{W}` for JS `\w`.
pub(crate) fn js_regex(pattern: &str) -> regex::Regex {
    regex::Regex::new(&pattern.replace("{W}", W)).expect("adapter regex is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[Adapter] = &[
        Adapter::TypeScript,
        Adapter::Tsx,
        Adapter::JavaScript,
        Adapter::Python,
        Adapter::Luau,
        Adapter::Lua,
        Adapter::Go,
        Adapter::Rust,
        Adapter::Java,
        Adapter::CSharp,
        Adapter::C,
        Adapter::Cpp,
        Adapter::Ruby,
        Adapter::Php,
        Adapter::Shell,
        Adapter::Kotlin,
        Adapter::Swift,
    ];

    #[test]
    fn every_grammar_loads_and_every_query_compiles() {
        for adapter in ALL {
            adapter
                .open()
                .unwrap_or_else(|e| panic!("{adapter:?}: {e}"));
        }
        for language in PARSED_LANGUAGES {
            assert!(adapter_for(language).is_some(), "{language}");
        }
        assert_eq!(adapter_for("markdown"), None);
    }

    #[test]
    fn real_ts_tsx_js_jsx_grammars_parse_declarations_and_imports() {
        let fixtures = [
            (
                "typescript",
                r#"import { dep } from "./dep"; export interface Shape { size: number }; export class Box implements Shape { size = 1; run() { return dep(); } } function local() {} export const arrow = () => 1; type Alias = Shape;"#,
            ),
            ("tsx", "export function View() { return <div>Hello</div>; }"),
            (
                "javascript",
                r#"import dep from "./dep.js"; export class Box { run() { return dep(); } } const local = () => 1;"#,
            ),
            ("jsx", "export const View = () => <div>Hello</div>;"),
        ];
        for (language, source) in fixtures {
            let mut open = adapter_for(language).unwrap().open().unwrap();
            let tree = open.parser.parse(source, None).unwrap();
            let root = tree.root_node();
            assert!(!root.has_error(), "{language}");
            assert!(
                named_children(root)
                    .iter()
                    .any(|n| n.kind() == "export_statement"),
                "{language}"
            );
        }
    }

    #[test]
    fn slices_quotes_like_js() {
        assert_eq!(js_slice_inner("\"./a\""), "./a");
        assert_eq!(js_slice_inner("'"), "");
        assert_eq!(js_slice_inner(""), "");
    }
}
