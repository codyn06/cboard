//! Deterministic changed-file to test mapping for `impacted_tests` (D-13). Pure.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImpactedTest {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Impact {
    pub tests: Vec<ImpactedTest>,
    /// Inputs with no known file or no impacted test.
    pub unmapped: Vec<String>,
    pub truncated: bool,
}

/// Most tests one result lists.
pub const MAX_TESTS: usize = 200;

/// True for test files by path convention (`tests/`, `*.test.*`, `*_test.go`, ...).
pub fn is_test_path(path: &str) -> bool {
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", path));
    dirs.split('/').any(|d| d == "tests" || d == "__tests__")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with("_test.go")
        || name.ends_with("_test.py")
        || (name.starts_with("test_") && name.ends_with(".py"))
}

/// The `<crate>/tests/` prefix for a Rust file under `<crate>/src/` or `<crate>/tests/`.
fn crate_tests(path: &str) -> Option<String> {
    if !path.ends_with(".rs") {
        return None;
    }
    let slashed = format!("/{path}");
    let at = slashed
        .rfind("/src/")
        .or_else(|| slashed.rfind("/tests/"))?;
    Some(format!("{}tests/", &path[..at]))
}

/// INV: follows `imports` (importer, imported) backwards from `changed` to test files; a changed
/// `.rs` file also lists its own crate's `tests/*` with a reason starting `convention:`; output is
/// sorted by path, without duplicates.
pub fn impacted(changed: &[String], imports: &[(String, String)], files: &[String]) -> Impact {
    let mut importers: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for (from, to) in imports {
        importers.entry(to).or_default().insert(from);
    }
    let known: HashSet<&str> = files.iter().map(String::as_str).collect();
    // path -> (rank, reason); the strongest reason (lowest) wins.
    let mut tests: BTreeMap<String, (u8, String)> = BTreeMap::new();
    let mut unmapped = BTreeSet::new();
    for start in changed {
        let mut found: Vec<(&str, u8, String)> = Vec::new();
        if is_test_path(start) {
            found.push((start, 0, "changed".into()));
        }
        let mut seen = HashSet::from([start.as_str()]);
        let mut queue = VecDeque::from([start.as_str()]);
        while let Some(at) = queue.pop_front() {
            for &from in importers.get(at).into_iter().flatten() {
                if !seen.insert(from) {
                    continue;
                }
                queue.push_back(from);
                if is_test_path(from) {
                    found.push((from, 1, format!("imports {at}")));
                }
            }
        }
        if let Some(prefix) = crate_tests(start) {
            for file in files {
                if file.starts_with(&prefix) && file.ends_with(".rs") {
                    found.push((file, 2, "convention: same-crate tests/".into()));
                }
            }
        }
        if found.is_empty() || !known.contains(start.as_str()) {
            unmapped.insert(start.clone());
        }
        for (path, rank, reason) in found {
            let new = (rank, reason);
            let slot = tests.entry(path.to_owned()).or_insert_with(|| new.clone());
            if new < *slot {
                *slot = new;
            }
        }
    }
    let truncated = tests.len() > MAX_TESTS;
    Impact {
        tests: tests
            .into_iter()
            .take(MAX_TESTS)
            .map(|(path, (_, reason))| ImpactedTest { path, reason })
            .collect(),
        unmapped: unmapped.into_iter().collect(),
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_imports_back_to_a_test_file() {
        let s = |v: &str| v.to_owned();
        let out = impacted(
            &[s("src/a.ts")],
            &[(s("src/a.test.ts"), s("src/a.ts"))],
            &[s("src/a.ts"), s("src/a.test.ts")],
        );
        assert_eq!(out.tests.len(), 1);
        assert_eq!(out.tests[0].path, "src/a.test.ts");
    }

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn test_path_conventions() {
        for p in [
            "tests/a.rs",
            "x/__tests__/a.js",
            "a.test.ts",
            "src/a.spec.js",
            "a_test.go",
            "p/test_a.py",
            "a_test.py",
        ] {
            assert!(is_test_path(p), "{p}");
        }
        for p in ["src/tests.rs", "contest.py", "test_a.rs", "src/latest/a.ts"] {
            assert!(!is_test_path(p), "{p}");
        }
    }

    #[test]
    fn walks_cycles_and_lists_same_crate_tests() {
        let imports = [
            ("src/b.ts", "src/a.ts"),
            ("src/a.ts", "src/b.ts"),
            ("t.test.ts", "src/b.ts"),
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()));
        let files = v(&[
            "src/a.ts",
            "src/b.ts",
            "t.test.ts",
            "c/x/src/lib.rs",
            "c/x/tests/it.rs",
            "c/y/tests/other.rs",
            "lone.ts",
        ]);
        let out = impacted(
            &v(&["src/a.ts", "c/x/src/lib.rs", "lone.ts", "nope.ts"]),
            &imports,
            &files,
        );
        let got: Vec<(&str, &str)> = out
            .tests
            .iter()
            .map(|t| (t.path.as_str(), t.reason.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("c/x/tests/it.rs", "convention: same-crate tests/"),
                ("t.test.ts", "imports src/b.ts"),
            ]
        );
        assert_eq!(out.unmapped, v(&["lone.ts", "nope.ts"]));
        assert!(!out.truncated);
    }

    #[test]
    fn caps_the_test_list() {
        let files: Vec<String> = (0..=MAX_TESTS)
            .map(|i| format!("tests/{i:03}.rs"))
            .collect();
        let out = impacted(&files, &[], &files);
        assert_eq!(out.tests.len(), MAX_TESTS);
        assert!(out.truncated);
    }
}
