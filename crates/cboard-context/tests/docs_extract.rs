//! Docs extraction and linking (ports of tests/unit/code-context-docs.test.ts extraction cases and
//! code-context-docs-links.test.ts reference/linking cases).

mod common;

use std::path::Path;

use cboard_context::docs::{
    adr_status, docs_config, excerpt, extract_docs, parse_markdown, references, DocsConfig,
    DocsExtraction, EXCERPT_BYTES,
};
use cboard_context::issues::GithubRepo;
use cboard_context::model::NodeInput;
use sha2::{Digest, Sha256};

const ORIGIN: &str = "https://github.com/acme/widgets.git";

fn big() -> String {
    format!("# Big\n\n## Huge\n\n{}\n", "word ".repeat(3000))
}

fn fixture_files() -> Vec<(&'static str, String)> {
    vec![
        ("README.md", "# Demo\n\nIntro text.\n\n## Install\n\nRun it.\n\n### Windows\n\nUse npm.\n\n## Empty\n\n## Usage\n\nCall it.\n".into()),
        ("docs/guide.md", "# Guide\n\n## Only\n\nbody\n".into()),
        ("docs/adr/0001-pick.md", "# 1. Pick\n\nStatus: Accepted\n\n## Context\n\nWhy.\n".into()),
        ("docs/plans/m1.md", "# M1\n\n## Steps\n\nDo it.\n".into()),
        ("notes/other.md", "# Other\n\n## A\n\nx\n".into()),
        ("docs/big.md", big()),
    ]
}

fn repo_of(origin: Option<&str>, files: &[(&str, String)]) -> tempfile::TempDir {
    let borrowed: Vec<(&str, &[u8])> = files.iter().map(|(p, c)| (*p, c.as_bytes())).collect();
    common::repo(origin, borrowed)
}

fn by<'a>(snap: &'a DocsExtraction, suffix: &str) -> &'a NodeInput {
    snap.snapshot
        .nodes
        .iter()
        .find(|n| n.client_key.ends_with(suffix))
        .unwrap_or_else(|| panic!("no node ending {suffix}"))
}

#[test]
fn builds_typed_nodes_part_of_edges_adr_status_and_merged_fragments() {
    let root = repo_of(None, &fixture_files());
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    assert_eq!(by(&snap, "README.md").node_type, "source");
    let adr = by(&snap, "docs/adr/0001-pick.md");
    assert_eq!(
        (adr.node_type.as_str(), adr.status.as_deref()),
        ("decision", Some("accepted"))
    );
    assert_eq!(by(&snap, "docs/plans/m1.md").node_type, "plan");
    assert_eq!(
        by(&snap, "docs/plans/m1.md").status.as_deref(),
        Some("planned")
    );
    assert_eq!(by(&snap, "README.md").status.as_deref(), Some("recorded"));
    let nodes = &snap.snapshot.nodes;
    assert!(!nodes.iter().any(|n| n.client_key.contains("notes/other")));
    // H3 folded into H2; heading-only "Empty" merged into "Install".
    let install = by(&snap, "README.md#install");
    assert_eq!(install.node_type, "excerpt");
    assert!(install.body.contains("### Windows"));
    assert!(install.body.contains("## Empty"));
    assert!(!nodes.iter().any(|n| n.client_key.ends_with("#empty")));
    assert!(!nodes.iter().any(|n| n.client_key.ends_with("#windows")));
    let part_of: Vec<_> = snap
        .snapshot
        .edges
        .iter()
        .filter(|e| e.edge_type == "part_of")
        .collect();
    assert!(part_of
        .iter()
        .any(|e| e.from == install.client_key && e.to == by(&snap, "README.md").client_key));
    let derived = snap
        .snapshot
        .edges
        .iter()
        .filter(|e| e.edge_type == "derived_from")
        .count();
    assert_eq!(derived, snap.summary.files);
    assert!(snap
        .snapshot
        .edges
        .iter()
        .filter(|e| e.edge_type == "derived_from")
        .all(|e| e.to == snap.repo_key));
    assert_eq!(install.provenance[0].start_line, 5);
    assert_eq!(install.provenance[0].end_line, 14);
    assert_eq!(install.properties["heading"], "Install");
    assert!(snap.namespace.starts_with("docs:") && snap.code_namespace.starts_with("code:"));
    assert_eq!(snap.namespace[5..], snap.code_namespace[5..]);
}

fn sha256(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[test]
fn excerpts_bodies_and_keeps_adr_file_bodies_capped_at_7800_bytes() {
    let mut files = fixture_files();
    files.push((
        "docs/adr/0002-big.md",
        format!("# 2. Big\n\nStatus: Accepted\n\n{}", big()),
    ));
    let root = repo_of(None, &files);
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    // A non-ADR section: a 512-byte excerpt, flagged as cut, never bodyTruncated.
    let huge = by(&snap, "big.md#huge");
    assert!(!huge.body.is_empty() && huge.body.len() <= EXCERPT_BYTES);
    assert_eq!(huge.properties["excerptTruncated"], true);
    assert!(huge.properties.get("bodyTruncated").is_none());
    // The ADR file node keeps its full text up to the 7,800-byte cap, with the pointer properties.
    let adr = by(&snap, "docs/adr/0002-big.md");
    assert_eq!(adr.node_type, "decision");
    assert_eq!(adr.body.len(), 7800);
    assert_eq!(adr.properties["bodyTruncated"], true);
    assert_eq!(adr.properties["pointer"], "repo");
    assert_eq!(adr.properties["path"], "docs/adr/0002-big.md");
    // Its sections are excerpts like any other section.
    let adr_section = by(&snap, "docs/adr/0002-big.md#huge");
    assert!(adr_section.body.len() <= EXCERPT_BYTES);
    assert_eq!(adr_section.properties["excerptTruncated"], true);
    // A short ADR keeps its whole text.
    let small = by(&snap, "docs/adr/0001-pick.md");
    assert!(small.body.contains("Status: Accepted") && small.body.contains("Why."));
    assert!(small.properties.get("bodyTruncated").is_none());
    // Short sections are whole and not flagged.
    let usage = by(&snap, "README.md#usage");
    assert!(usage.properties.get("excerptTruncated").is_none());
    assert!(usage.body.contains("Call it."));
    // Every cut counts once: big.md#huge, the ADR body, and the ADR's #huge section.
    assert_eq!(snap.summary.truncated, 3);
}

#[test]
fn excerpt_skips_front_matter_packs_whole_paragraphs_and_cuts_on_char_boundaries() {
    assert_eq!(excerpt(""), (String::new(), false));
    let (text, cut) = excerpt("---\ntitle: x\n---\n\nFirst para.\n\nSecond.\n");
    assert_eq!((text.as_str(), cut), ("First para.\n\nSecond.", false));
    // A heading-only first paragraph is followed by the next paragraph, cut at a word boundary.
    let section = format!("## Writing\n\n{}", "word ".repeat(200));
    let (text, cut) = excerpt(&section);
    assert!(cut);
    assert!(text.starts_with("## Writing\n\nword word"), "{text:?}");
    assert!(
        text.len() <= EXCERPT_BYTES && text.len() > EXCERPT_BYTES - 8,
        "{}",
        text.len()
    );
    assert!(text.ends_with("word"), "ends on a whole word: {text:?}");
    // A word boundary is used for a long first paragraph too; one unbroken word is cut on a char.
    let (text, cut) = excerpt(&"alpha ".repeat(100));
    assert!(cut && text.len() <= EXCERPT_BYTES && text.ends_with("alpha"));
    // An empty front-matter block is skipped too.
    let (text, cut) = excerpt("---\n---\n\nBody.\n");
    assert_eq!((text.as_str(), cut), ("Body.", false));
    // 40-byte paragraph, then 200-byte paragraphs: 40 + 2 + 200 + 2 + 200 = 444; a third passes 512.
    let first = "a".repeat(40);
    let para = "b".repeat(200);
    let (text, cut) = excerpt(&format!("{first}\n\n{para}\n\n{para}\n\n{para}\n"));
    assert_eq!(text, format!("{first}\n\n{para}\n\n{para}"));
    assert!(cut);
    // CRLF blank lines separate paragraphs too.
    let (text, cut) = excerpt("One.\r\n\r\nTwo.\r\n");
    assert_eq!((text.as_str(), cut), ("One.\r\n\r\nTwo.", false));
    // A first paragraph over the cap is cut on a char boundary.
    let (text, cut) = excerpt(&"é".repeat(400));
    assert!(cut && text.len() <= EXCERPT_BYTES && text.len() >= EXCERPT_BYTES - 1);
    assert!(text.chars().all(|c| c == 'é'));
}

#[test]
fn file_and_section_nodes_carry_repo_pointers_without_a_commit_property() {
    let root = repo_of(None, &fixture_files());
    let head = common::git(root.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let readme = fixture_files()[0].1.clone();
    let parsed = parse_markdown(&readme);
    let usage = parsed
        .sections
        .iter()
        .find(|s| s.heading == "Usage")
        .unwrap();
    for (suffix, source) in [
        ("README.md", parsed.intro.clone()),
        ("README.md#usage", usage.text.clone()),
    ] {
        let n = by(&snap, suffix);
        assert_eq!(n.properties["pointer"], "repo", "{suffix}");
        assert_eq!(n.properties["path"], "README.md", "{suffix}");
        assert_eq!(n.properties["contentSha256"], sha256(&source), "{suffix}");
        assert!(n.properties.get("commit").is_none(), "{suffix}");
        assert_eq!(n.provenance[0].commit, head, "{suffix}");
    }
    for n in &snap.snapshot.nodes {
        assert_eq!(n.properties["pointer"], "repo", "{}", n.client_key);
        assert!(n.properties["contentSha256"]
            .as_str()
            .is_some_and(|h| h.len() == 64));
    }
}

#[test]
fn the_provenance_line_range_holds_the_excerpt() {
    let root = repo_of(None, &fixture_files());
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let text = std::fs::read_to_string(root.path().join("README.md")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    for suffix in ["README.md", "README.md#usage", "README.md#install"] {
        let n = by(&snap, suffix);
        let loc = &n.provenance[0];
        // A file node's range counts the empty line after the final newline.
        let end = (loc.end_line as usize).min(lines.len());
        let range = lines[loc.start_line as usize - 1..end].join("\n");
        assert!(!n.body.is_empty(), "{suffix}");
        for para in n.body.split("\n\n") {
            assert!(
                range.contains(para.trim()),
                "{suffix}: {para:?} not in lines {}..{}",
                loc.start_line,
                loc.end_line
            );
        }
    }
}

#[test]
fn honours_docs_include_and_exclude_globs() {
    let root = repo_of(None, &fixture_files());
    let paths = |c: DocsConfig| -> Vec<String> {
        let mut found: Vec<String> = extract_docs(root.path(), &c)
            .unwrap()
            .snapshot
            .nodes
            .iter()
            .filter(|n| ["source", "decision", "plan"].contains(&n.node_type.as_str()))
            .map(|n| n.properties["path"].as_str().unwrap().to_string())
            .collect();
        found.sort();
        found
    };
    let list = |items: &[&str]| Some(items.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(
        paths(DocsConfig {
            include: list(&["notes/**"]),
            exclude: None
        }),
        ["notes/other.md"]
    );
    assert_eq!(
        paths(DocsConfig {
            include: None,
            exclude: list(&["docs/big.md", "docs/plans/**", "docs/adr/**"])
        }),
        ["README.md", "docs/guide.md"]
    );
    // An empty include list means the defaults.
    assert_eq!(
        paths(DocsConfig {
            include: list(&[]),
            exclude: None
        })
        .len(),
        5
    );
}

#[test]
fn reads_adr_status_from_several_shapes() {
    assert_eq!(
        adr_status("# T\n\n## Status\n\nProposed\n"),
        Some("proposed")
    );
    assert_eq!(adr_status("# T\n"), None);
    assert_eq!(
        adr_status("# T\n\n**Status:** Approved by the team\n"),
        Some("accepted")
    );
    assert_eq!(
        adr_status("# T\r\n\r\nstatus: superseded by 0004\r\n"),
        Some("superseded")
    );
    assert_eq!(adr_status("Status: Decided\n"), Some("decided"));
    assert_eq!(adr_status("Status: REJECTED\n"), Some("rejected"));
    assert_eq!(adr_status("Status: weird\n"), None);
}

#[test]
fn strips_bom_and_reads_crlf_documents() {
    let files = vec![(
        "README.md",
        "\u{feff}# Title\r\n\r\nIntro.\r\n\r\n## One\r\n\r\nBody.\r\n".to_string(),
    )];
    let root = repo_of(None, &files);
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let file = by(&snap, "README.md");
    assert_eq!(file.title, "Title");
    assert_eq!(file.body, "Intro.");
    let one = by(&snap, "README.md#one");
    assert_eq!(one.body, "## One\r\n\r\nBody.".replace("\r\n", "\n"));
    assert_eq!(file.provenance[0].end_line, 8);
}

#[test]
fn parse_markdown_skips_fenced_headings_and_handles_closing_hashes() {
    let parsed = parse_markdown("# T\n\nintro\n\n~~~\n## fake\n~~~\n\n## Real ##\n\ntext\n");
    assert_eq!(parsed.title.as_deref(), Some("T"));
    assert_eq!(parsed.intro, "intro\n\n~~~\n## fake\n~~~");
    assert_eq!(parsed.sections.len(), 1);
    assert_eq!(parsed.sections[0].heading, "Real");
    assert_eq!(
        (parsed.sections[0].start_line, parsed.sections[0].end_line),
        (9, 12)
    );
    // Leading heading-only fragments join the first section with content.
    let parsed = parse_markdown("## A\n\n## B\n\ntext\n");
    assert_eq!(parsed.sections.len(), 1);
    assert_eq!(parsed.sections[0].text, "## A\n\n## B\n\ntext");
    assert_eq!(parsed.sections[0].start_line, 1);
}

const LINKED_README: &str = "# Demo\n\nSee [guide](docs/guide.md) and #7.\n\n## Usage\n\nRead [the setup](docs/guide.md#setup), [again](./docs/guide.md#setup), [gone](docs/none.md), `#9`, [site](https://example.com/x.md).\nAlso https://github.com/acme/widgets/issues/8 and https://github.com/other/repo/issues/7.\n";
const LINKED_GUIDE: &str = "# Guide\n\n## Setup\n\nBack to [usage](../README.md#usage) or [top](../README.md).\n\n```\n[x](../README.md) #7\n```\n";

fn widgets() -> GithubRepo {
    GithubRepo {
        owner: "acme".into(),
        name: "widgets".into(),
    }
}

#[test]
fn finds_relative_links_and_same_repo_issue_references_skipping_code_and_other_repos() {
    let found = references(LINKED_README, Some(&widgets()));
    let links: Vec<(&str, &str)> = found
        .links
        .iter()
        .map(|l| (l.path.as_str(), l.anchor.as_str()))
        .collect();
    assert_eq!(
        links,
        [
            ("docs/guide.md", ""),
            ("docs/guide.md", "setup"),
            ("./docs/guide.md", "setup"),
            ("docs/none.md", ""),
        ]
    );
    let mut issues = found.issues.clone();
    issues.sort();
    assert_eq!(issues, [7, 8]);
    assert!(references("see #7", None).issues.is_empty());
}

#[test]
fn links_issue_numbers_only_after_start_whitespace_open_paren_or_bracket() {
    let issues = |text: &str| {
        let mut v = references(text, Some(&widgets())).issues;
        v.sort();
        v
    };
    assert_eq!(issues("#1 first\nx (#2) [#3] a #4."), [1, 2, 3, 4]);
    assert!(issues("a-#5 b:#6 '#7' ##8 v1#9 &#10;").is_empty());
}

#[test]
fn links_imported_files_and_sections_with_deduplicated_mentions_edges() {
    let files = vec![
        ("README.md", LINKED_README.to_string()),
        ("docs/guide.md", LINKED_GUIDE.to_string()),
    ];
    let root = repo_of(Some(ORIGIN), &files);
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let key = |suffix: &str| by(&snap, suffix).client_key.clone();
    let mut mentions: Vec<(String, String)> = snap
        .snapshot
        .edges
        .iter()
        .filter(|e| e.edge_type == "mentions")
        .map(|e| (e.from.clone(), e.to.clone()))
        .collect();
    mentions.sort();
    let mut want = vec![
        (key("README.md"), key("docs/guide.md")),
        (key("README.md#usage"), key("docs/guide.md#setup")),
        (key("docs/guide.md#setup"), key("README.md#usage")),
        (key("docs/guide.md#setup"), key("README.md")),
    ];
    want.sort();
    assert_eq!(mentions, want);
    let mut numbers: Vec<u64> = snap.issue_refs.iter().map(|r| r.number).collect();
    numbers.sort();
    assert_eq!(numbers, [7, 8]);
}

#[test]
fn resolves_percent_encoded_and_root_relative_links() {
    let files = vec![
        (
            "README.md",
            "# R\n\n[a](/docs/my%20guide.md) [b](docs/bad%zz.md)\n".to_string(),
        ),
        ("docs/my guide.md", "# G\n\n## S\n\ntext\n".to_string()),
        ("docs/bad%zz.md", "# B\n\n## S\n\ntext\n".to_string()),
    ];
    let root = repo_of(Some(ORIGIN), &files);
    let snap = extract_docs(root.path(), &DocsConfig::default()).unwrap();
    let mut targets: Vec<String> = snap
        .snapshot
        .edges
        .iter()
        .filter(|e| e.edge_type == "mentions")
        .map(|e| e.to.rsplit(':').next().unwrap().to_string())
        .collect();
    targets.sort();
    // A malformed escape keeps the raw path, which is then a file of its own.
    assert_eq!(targets, ["docs/bad%zz.md", "docs/my guide.md"]);
}

#[test]
fn reads_the_docs_block_of_cboard_json_ignoring_malformed_values() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = |text: &str| {
        std::fs::write(dir.path().join(".cboard.json"), text).unwrap();
        docs_config(dir.path())
    };
    assert_eq!(docs_config(Path::new(dir.path())), DocsConfig::default());
    assert_eq!(cfg("not json"), DocsConfig::default());
    assert_eq!(cfg(r#"{"docs": "x"}"#), DocsConfig::default());
    assert_eq!(cfg(r#"{"docs": null}"#), DocsConfig::default());
    let c = cfg(r#"{"docs": {"include": ["a/**", 3, "b.md"], "exclude": "nope"}}"#);
    assert_eq!(
        c.include,
        Some(vec!["a/**".to_string(), "b.md".to_string()])
    );
    assert_eq!(c.exclude, None);
}
