//! The README and the download page say how many MCP tools the server has.

use std::path::Path;

/// The numbers written as "N tools" in `text`.
fn counts(text: &str) -> Vec<usize> {
    text.match_indices(" tools")
        .filter_map(|(at, _)| {
            let before = &text[..at];
            let digits = before.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            before[digits..].parse().ok()
        })
        .collect()
}

#[test]
fn docs_state_the_real_tool_count() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap();
    let tools: serde_json::Value =
        serde_json::from_str(&read("crates/cboard-server/src/mcp/tools.json")).unwrap();
    let want = tools.as_array().unwrap().len();
    for file in ["README.md", "web-downloader/index.html"] {
        let found = counts(&read(file));
        assert!(!found.is_empty(), "{file} no longer names the tool count");
        assert!(
            found.iter().all(|n| *n == want),
            "{file} says {found:?}, tools.json has {want}"
        );
    }
}
