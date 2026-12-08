//! Language detection and the tiny glob. Port of `packages/code-context/src/languages.ts`.

use regex::Regex;

/// File extension (lower case, with dot) to language name.
const BY_EXTENSION: &[(&str, &str)] = &[
    (".ts", "typescript"),
    (".mts", "typescript"),
    (".cts", "typescript"),
    (".tsx", "tsx"),
    (".js", "javascript"),
    (".mjs", "javascript"),
    (".cjs", "javascript"),
    (".jsx", "jsx"),
    (".py", "python"),
    (".go", "go"),
    (".rs", "rust"),
    (".java", "java"),
    (".kt", "kotlin"),
    (".kts", "kotlin"),
    (".swift", "swift"),
    (".cs", "csharp"),
    (".c", "c"),
    (".h", "c"),
    (".cpp", "cpp"),
    (".cc", "cpp"),
    (".cxx", "cpp"),
    (".hpp", "cpp"),
    (".hh", "cpp"),
    (".rb", "ruby"),
    (".php", "php"),
    (".sh", "shell"),
    (".bash", "shell"),
    (".zsh", "shell"),
    (".ps1", "powershell"),
    (".lua", "lua"),
    (".luau", "luau"),
    (".sql", "sql"),
    (".html", "html"),
    (".htm", "html"),
    (".css", "css"),
    (".scss", "scss"),
    (".json", "json"),
    (".jsonc", "json"),
    (".yaml", "yaml"),
    (".yml", "yaml"),
    (".toml", "toml"),
    (".md", "markdown"),
    (".mdx", "mdx"),
    (".xml", "xml"),
    (".vue", "vue"),
    (".svelte", "svelte"),
    (".dart", "dart"),
    (".scala", "scala"),
    (".ex", "elixir"),
    (".exs", "elixir"),
    (".erl", "erlang"),
    (".hs", "haskell"),
    (".ml", "ocaml"),
    (".r", "r"),
    (".jl", "julia"),
    (".zig", "zig"),
    (".nim", "nim"),
    (".gd", "gdscript"),
    (".tf", "terraform"),
];
const BY_FILENAME: &[(&str, &str)] = &[("Dockerfile", "dockerfile"), ("Makefile", "make")];
const BY_INTERPRETER: &[(&str, &str)] = &[
    ("node", "javascript"),
    ("deno", "typescript"),
    ("bash", "shell"),
    ("sh", "shell"),
    ("zsh", "shell"),
    ("python", "python"),
    ("ruby", "ruby"),
    ("php", "php"),
    ("lua", "lua"),
    ("luau", "luau"),
    ("pwsh", "powershell"),
];

fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// Language for a path; `head` (the file's first characters) is used for shebangs of
/// extensionless scripts.
pub fn language_of(path: &str, head: &str) -> Option<&'static str> {
    let name = &path[path.rfind('/').map_or(0, |i| i + 1)..];
    let dot = name.rfind('.');
    if let Some(dot) = dot.filter(|d| *d > 0) {
        return lookup(BY_EXTENSION, &name[dot..].to_lowercase());
    }
    if let Some(found) = lookup(BY_FILENAME, name) {
        return Some(found);
    }
    if dot.is_none() && head.starts_with("#!") {
        let first = head.split('\n').next().unwrap_or("");
        let first = first.strip_suffix('\r').unwrap_or(first);
        let words: Vec<&str> = js_split_whitespace(first[2..].trim());
        let program = words
            .first()
            .copied()
            .unwrap_or("")
            .rsplit('/')
            .next()
            .unwrap_or("");
        let interpreter = if program == "env" {
            words.iter().skip(1).find(|w| !w.starts_with('-')).copied()
        } else {
            Some(program)
        };
        // python3 and python3.12 map to python
        return interpreter.and_then(|i| {
            lookup(
                BY_INTERPRETER,
                i.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'),
            )
        });
    }
    None
}

/// `text.split(/\s+/)`: like JS, an empty string gives one empty word.
fn js_split_whitespace(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return vec![""];
    }
    text.split(char::is_whitespace)
        .filter(|w| !w.is_empty())
        .collect()
}

/// Tiny glob: `**` any depth, `*` within a segment, `?` one character. A pattern without a
/// slash matches the base name at any depth; a trailing slash means a directory prefix.
#[derive(Debug, Clone)]
pub struct GlobMatcher {
    re: Regex,
    anchored: bool,
    dir_prefix: bool,
}

impl GlobMatcher {
    pub fn is_match(&self, path: &str) -> bool {
        if self.anchored || self.dir_prefix {
            self.re.is_match(path)
        } else {
            self.re.is_match(path.rsplit('/').next().unwrap_or(path))
        }
    }
}

pub fn glob_matcher(pattern: &str) -> GlobMatcher {
    let mut glob = pattern
        .strip_prefix("./")
        .or_else(|| pattern.strip_prefix('/'))
        .unwrap_or(pattern)
        .to_string();
    let chars: Vec<char> = glob.chars().collect();
    let anchored = chars.len() > 1 && chars[..chars.len() - 1].contains(&'/');
    if glob.ends_with('/') {
        glob.push_str("**");
    }
    let chars: Vec<char> = glob.chars().collect();
    let mut source = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '*' && chars.get(i + 1) == Some(&'*') {
            if chars.get(i + 2) == Some(&'/') {
                source.push_str("(?:.*/)?");
                i += 2;
            } else {
                source.push_str(".*");
                i += 1;
            }
        } else if c == '*' {
            source.push_str("[^/]*");
        } else if c == '?' {
            source.push_str("[^/]");
        } else {
            source.push_str(&regex::escape(&c.to_string()));
        }
        i += 1;
    }
    let re = Regex::new(&format!("^{source}$")).expect("glob regex is always valid");
    let dir_prefix = pattern.ends_with('/') && !anchored;
    GlobMatcher {
        re,
        anchored,
        dir_prefix,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_extensions_filenames_and_shebangs() {
        assert_eq!(language_of("a.c", ""), Some("c"));
        assert_eq!(language_of("a.h", ""), Some("c"));
        for ext in ["cpp", "cc", "cxx", "hpp", "hh"] {
            assert_eq!(language_of(&format!("a.{ext}"), ""), Some("cpp"));
        }
        assert_eq!(language_of("src/App.TSX", ""), Some("tsx"));
        assert_eq!(language_of("x/Dockerfile", ""), Some("dockerfile"));
        assert_eq!(language_of(".bashrc", ""), None);
        assert_eq!(language_of("notes.weird", ""), None);
        assert_eq!(
            language_of("bin/run", "#!/usr/bin/env bash\necho"),
            Some("shell")
        );
        assert_eq!(
            language_of("bin/run", "#!/usr/bin/env -S python3.12 -u\n"),
            Some("python")
        );
        assert_eq!(
            language_of("bin/run", "#!/usr/local/bin/node\r\n"),
            Some("javascript")
        );
        assert_eq!(language_of("bin/run", "#!/bin/unknown\n"), None);
        assert_eq!(language_of("bin/run", "no shebang"), None);
    }

    #[test]
    fn globs_follow_the_js_rules() {
        assert!(glob_matcher("*.md").is_match("docs/a.md"));
        assert!(!glob_matcher("*.md").is_match("docs/a.mdx"));
        assert!(glob_matcher("src/**").is_match("src/a/b.ts"));
        assert!(!glob_matcher("src/**").is_match("lib/src/a.ts"));
        assert!(glob_matcher("**/*.luau").is_match("src/shared/G.luau"));
        assert!(glob_matcher("**/*.luau").is_match("G.luau"));
        assert!(glob_matcher("./gen/*.go").is_match("gen/api.go"));
        assert!(!glob_matcher("gen/*.go").is_match("gen/sub/api.go"));
        assert!(glob_matcher("third/**").is_match("third/lib.py"));
        assert!(glob_matcher("bad.ts").is_match("src/bad.ts"));
        assert!(glob_matcher("a?c.ts").is_match("x/abc.ts"));
        // A trailing slash without another slash is a directory prefix matched on the full path.
        assert!(glob_matcher("docs/").is_match("docs/a/b.md"));
        assert!(!glob_matcher("docs/").is_match("x/docs/a.md"));
        assert!(glob_matcher("a+b(c).ts").is_match("a+b(c).ts"));
    }
}
