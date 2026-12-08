//! Lua and Luau, with Rojo `.project.json` instance paths. Port of `adapters/lua-family.ts`.

use std::collections::HashMap;
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use tree_sitter::Node;

use super::{js_regex, posix, text, ImportFiles};

const SCRIPT_EXTENSIONS: [&str; 2] = [".luau", ".lua"];
/// `SCRIPT_KINDS.flatMap(kind => SCRIPT_EXTENSIONS.map(e => kind + e))`.
const FILE_SUFFIXES: [&str; 6] = [
    ".server.luau",
    ".server.lua",
    ".client.luau",
    ".client.lua",
    ".luau",
    ".lua",
];
static INIT_FILE: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^init(\.server|\.client)?\.luau?$"));
static OWN_SUFFIX: LazyLock<Regex> = LazyLock::new(|| js_regex(r"(\.(server|client))?\.luau?$"));
static OWNER: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^([^.:]+)[.:]"));
static ALIAS: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(r"(?m)^local\s+([A-Za-z_]{W}*)\s*(?::[^=\n]+)?=\s*([^\n]+?)\s*;?\s*(?:--.*)?$")
});
static BASE: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\s*([A-Za-z_]{W}*)"));
// JS: /^(?:\.\s*([A-Za-z_]\w*)|:\s*(?:GetService|WaitForChild|FindFirstChild)\s*\(\s*(["'])(.*?)\2\s*(?:,[^()]*)?\)|\[\s*(["'])(.*?)\4\s*\])/
// The backreferences become alternations: groups 2/3 are the call name, 4/5 the index name.
static STEP: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(
        r#"^(?:\.\s*([A-Za-z_]{W}*)|:\s*(?:GetService|WaitForChild|FindFirstChild)\s*\(\s*(?:"(.*?)"|'(.*?)')\s*(?:,[^()]*)?\)|\[\s*(?:"(.*?)"|'(.*?)')\s*\])"#,
    )
});
// JS: /^(["'])([^"'\\]*)\1$/
static QUOTED: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"^(?:"([^"'\\]*)"|'([^"'\\]*)')$"#));

/// `local f = function` / `M.f = function`: the assigned name (single target only).
pub fn symbol_name(node: Node, src: &str) -> Option<String> {
    if node.kind() != "assignment_statement" {
        return None;
    }
    let targets = node.named_child(0)?;
    if targets.kind() == "variable_list" && targets.named_child_count() == 1 {
        targets.named_child(0).map(|n| text(n, src).to_string())
    } else {
        None
    }
}

/// Name of the table the chunk returns (`return M`), if it is a plain identifier.
fn returned_module<'s>(chunk: Node, src: &'s str) -> Option<&'s str> {
    for i in (0..chunk.named_child_count()).rev() {
        let child = chunk.named_child(i as u32)?;
        if child.kind() == "return_statement" {
            let list = child.named_child(0);
            let value = list.and_then(|l| l.named_child(0));
            return match (list, value) {
                (Some(list), Some(value))
                    if value.kind() == "identifier" && list.named_child_count() == 1 =>
                {
                    Some(text(value, src))
                }
                _ => None,
            };
        }
    }
    None
}

/// Module members (`function M.f`, `function M:m`, `M.f = function`) of the returned table, and `export type`.
pub fn is_exported(node: Node, name: &str, src: &str) -> bool {
    if node.kind() == "type_definition" {
        return text(node, src).starts_with("export");
    }
    let Some(chunk) = node.parent().filter(|p| p.kind() == "chunk") else {
        return false;
    };
    let owner = OWNER
        .captures(name)
        .and_then(|m| m.get(1))
        .map(|m| m.as_str());
    owner.is_some() && owner == returned_module(chunk, src)
}

// ---- Rojo: instance paths <-> repo files ----------------------------------------------------

/// A JSON value with object keys in JS property order (integer keys first, ascending, then
/// insertion order; a repeated key keeps its first position and its last value), because
/// `Object.entries` order decides which mapping wins.
#[derive(Debug, Clone, PartialEq)]
enum JsJson {
    Object(Vec<(String, JsJson)>),
    Array(Vec<JsJson>),
    String(String),
    Other,
}

impl JsJson {
    fn get(&self, key: &str) -> Option<&JsJson> {
        match self {
            Self::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// A canonical array index (`"0"`, `"12"`, below 2^32 - 1), which JS orders first.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    key.parse::<u32>().ok().filter(|n| *n != u32::MAX)
}

impl<'de> Deserialize<'de> for JsJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JsVisitor;
        impl<'de> Visitor<'de> for JsVisitor {
            type Value = JsJson;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON")
            }
            fn visit_bool<E>(self, _: bool) -> Result<JsJson, E> {
                Ok(JsJson::Other)
            }
            fn visit_i64<E>(self, _: i64) -> Result<JsJson, E> {
                Ok(JsJson::Other)
            }
            fn visit_u64<E>(self, _: u64) -> Result<JsJson, E> {
                Ok(JsJson::Other)
            }
            fn visit_f64<E>(self, _: f64) -> Result<JsJson, E> {
                Ok(JsJson::Other)
            }
            fn visit_unit<E>(self) -> Result<JsJson, E> {
                Ok(JsJson::Other)
            }
            fn visit_str<E>(self, v: &str) -> Result<JsJson, E> {
                Ok(JsJson::String(v.to_string()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<JsJson, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(JsJson::Array(items))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<JsJson, A::Error> {
                let mut entries: Vec<(String, JsJson)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, JsJson>()? {
                    match entries.iter_mut().find(|(k, _)| *k == key) {
                        Some(entry) => entry.1 = value,
                        None => entries.push((key, value)),
                    }
                }
                let (mut indexed, named): (Vec<_>, Vec<_>) = entries
                    .into_iter()
                    .partition(|(k, _)| array_index(k).is_some());
                indexed.sort_by_key(|(k, _)| array_index(k));
                indexed.extend(named);
                Ok(JsJson::Object(indexed))
            }
        }
        deserializer.deserialize_any(JsVisitor)
    }
}

#[derive(Debug, Default)]
pub(super) struct RojoMap {
    file_to_instance: HashMap<String, Vec<String>>,
    instance_to_file: HashMap<Vec<String>, String>,
}

impl RojoMap {
    fn map_file(&mut self, file: &str, instance: Vec<String>) {
        if !self.instance_to_file.contains_key(&instance) {
            self.instance_to_file
                .insert(instance.clone(), file.to_string());
            self.file_to_instance.insert(file.to_string(), instance);
        }
    }
}

/// Instance name of a script file under a mapped folder, or `None` for non-script files.
fn script_instance(relative: &str) -> Option<Vec<String>> {
    let mut parts: Vec<String> = relative.split('/').map(str::to_string).collect();
    let base = parts.pop().unwrap_or_default();
    let suffix = FILE_SUFFIXES
        .iter()
        .find(|s| base.ends_with(*s) && base.len() > s.len())?;
    if !INIT_FILE.is_match(&base) {
        parts.push(base[..base.len() - suffix.len()].to_string());
    }
    Some(parts)
}

fn walk_project(node: &JsJson, instance: &[String], files: &ImportFiles, map: &mut RojoMap) {
    let entries: Vec<(String, &JsJson)> = match node {
        JsJson::Object(entries) => entries.iter().map(|(k, v)| (k.clone(), v)).collect(),
        JsJson::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        _ => return,
    };
    if let Some(JsJson::String(target)) = node.get("$path") {
        let path = posix::normalize(&target.replace('\\', "/"));
        if files.has(&path) {
            map.map_file(&path, instance.to_vec());
        } else {
            let prefix = format!("{path}/");
            for file in files.list {
                if let Some(relative) = file.strip_prefix(&prefix) {
                    if let Some(inner) = script_instance(relative) {
                        let mut full = instance.to_vec();
                        full.extend(inner);
                        map.map_file(file, full);
                    }
                }
            }
        }
    }
    for (name, child) in entries {
        if !name.starts_with('$') {
            let mut next = instance.to_vec();
            next.push(name);
            walk_project(child, &next, files, map);
        }
    }
}

/// `a.localeCompare(b)` for project file names: case-insensitive first, then by code point.
/// shortcut: an ICU collation is not reproduced; root project names are plain ASCII in practice.
fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

pub(super) fn rojo_map(files: &ImportFiles) -> RojoMap {
    let mut map = RojoMap::default();
    let mut projects: Vec<&String> = files
        .list
        .iter()
        .filter(|f| !f.contains('/') && f.ends_with(".project.json"))
        .collect();
    projects.sort_by(|a, b| {
        (*b == "default.project.json")
            .cmp(&(*a == "default.project.json"))
            .then_with(|| locale_compare(a, b))
    });
    for project in projects {
        // A malformed project file maps nothing.
        if let Ok(parsed) = serde_json::from_str::<JsJson>(files.read(project).unwrap_or("")) {
            if let Some(tree) = parsed.get("tree") {
                walk_project(tree, &[], files, &mut map);
            }
        }
    }
    map
}

/// Top-level `local X = <expression>` lines; later resolved when X is used as a require base.
fn aliases(text: &str) -> HashMap<String, String> {
    let mut found = HashMap::new();
    for m in ALIAS.captures_iter(text) {
        if let (Some(name), Some(value)) = (m.get(1), m.get(2)) {
            if !value.as_str().is_empty() {
                found.insert(name.as_str().to_string(), value.as_str().to_string());
            }
        }
    }
    found
}

/// Instance path of a simple expression: game/script/alias followed by .Name, :GetService(..) etc.
fn instance_path(
    expression: &str,
    from: &str,
    map: &RojoMap,
    alias_of: &HashMap<String, String>,
    depth: usize,
) -> Option<Vec<String>> {
    let base = BASE.captures(expression)?;
    if depth > 5 {
        return None;
    }
    let name = base.get(1)?.as_str();
    let mut rest = &expression[base.get(0)?.end()..];
    let mut path: Option<Vec<String>> = match name {
        "game" => Some(Vec::new()),
        "script" => map.file_to_instance.get(from).cloned(),
        other => alias_of
            .get(other)
            .and_then(|alias| instance_path(alias, from, map, alias_of, depth + 1)),
    };
    rest = rest.trim_start();
    while let Some(current) = path.as_mut() {
        if rest.is_empty() {
            break;
        }
        let step = STEP.captures(rest)?;
        let dotted = step.get(1).map(|m| m.as_str());
        let name = dotted
            .or_else(|| step.get(2).or_else(|| step.get(3)).map(|m| m.as_str()))
            .or_else(|| step.get(4).or_else(|| step.get(5)).map(|m| m.as_str()))?;
        if dotted == Some("Parent") {
            if current.is_empty() {
                return None;
            }
            current.pop();
        } else {
            current.push(name.to_string());
        }
        rest = rest[step.get(0)?.end()..].trim_start();
    }
    path
}

// ---- string requires --------------------------------------------------------------------------

fn resolve_string(spec: &str, from: &str, files: &ImportFiles, root_first: bool) -> Option<String> {
    let dir = posix::dirname(from);
    let base = posix::basename(from);
    let own = if INIT_FILE.is_match(base) {
        dir.clone()
    } else {
        posix::join(&[&dir, &OWN_SUFFIX.replace(base, "")])
    };
    let relative: Vec<String> = if let Some(inner) = spec.strip_prefix("@self/") {
        vec![posix::join(&[&own, inner])]
    } else if spec.starts_with("./") || spec.starts_with("../") {
        vec![posix::join(&[&dir, spec])]
    } else {
        Vec::new()
    };
    // `a.b` (Lua module path) is relative to the repository root; `a/b` or `a` to the requiring file.
    let bare = if spec.contains('/') {
        spec.to_string()
    } else {
        spec.replace('.', "/")
    };
    let targets = if !relative.is_empty() {
        relative
    } else if root_first {
        vec![bare.clone(), posix::join(&[&dir, &bare])]
    } else {
        vec![posix::join(&[&dir, spec]), bare]
    };
    for target in targets.iter().map(|t| posix::normalize(t)) {
        let candidates = std::iter::once(target.clone())
            .chain(SCRIPT_EXTENSIONS.iter().map(|e| format!("{target}{e}")))
            .chain(
                SCRIPT_EXTENSIONS
                    .iter()
                    .map(|e| format!("{target}/init{e}")),
            );
        for candidate in candidates {
            if files.has(&candidate) && SCRIPT_EXTENSIONS.iter().any(|e| candidate.ends_with(e)) {
                return Some(candidate);
            }
        }
    }
    None
}

/// `source` is the `require` argument: a string path, or a Rojo instance expression.
pub fn resolve_import(
    source: &str,
    from: &str,
    files: &ImportFiles,
    root_first: bool,
) -> Option<String> {
    if let Some(quoted) = QUOTED.captures(source.trim()) {
        let spec = quoted
            .get(1)
            .or_else(|| quoted.get(2))
            .map_or("", |m| m.as_str());
        return resolve_string(spec, from, files, root_first);
    }
    let map = files.rojo.get_or_init(|| rojo_map(files));
    let alias_of = aliases(files.read(from).unwrap_or(""));
    let path = instance_path(source, from, map, &alias_of, 0)?;
    map.instance_to_file.get(&path).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_json_keeps_js_property_order() {
        let parsed: JsJson =
            serde_json::from_str(r#"{"b":1,"2":"x","a":{"$path":"p"},"1":[],"b":"last"}"#).unwrap();
        let JsJson::Object(entries) = &parsed else {
            panic!("object");
        };
        let keys: Vec<&str> = entries.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["1", "2", "b", "a"]);
        assert_eq!(parsed.get("b"), Some(&JsJson::String("last".into())));
    }

    #[test]
    fn script_instances_follow_rojo_names() {
        assert_eq!(
            script_instance("a/B.server.luau"),
            Some(vec!["a".into(), "B".into()])
        );
        assert_eq!(
            script_instance("a/init.client.lua"),
            Some(vec!["a".to_string()])
        );
        assert_eq!(script_instance("a/.luau"), None);
        assert_eq!(script_instance("a/readme.md"), None);
    }
}
