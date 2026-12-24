//! Deterministic changed-file to test mapping for `impacted_tests` (D-13). Pure.

use serde::Serialize;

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

/// True for test files by path convention (`tests/`, `*.test.*`, `*_test.go`, ...).
pub fn is_test_path(_path: &str) -> bool {
    false
}

/// INV: follows `imports` (importer, imported) backwards from `changed` to test files; a changed
/// `.rs` file also lists its own crate's `tests/*` with a reason starting `convention:`; output is
/// sorted by path, without duplicates.
pub fn impacted(_changed: &[String], _imports: &[(String, String)], _files: &[String]) -> Impact {
    Impact::default()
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
}
