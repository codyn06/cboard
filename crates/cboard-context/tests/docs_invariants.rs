//! Port of tests/unit/docs-invariants.test.ts: docs/invariants.md parsing (parse_docs).

use cboard_context::docs_parse::{parse_docs, DocFile, ParsedDocs};

const INV: &str = "docs/invariants.md";
const FIXTURE: &str = r#"# Architecture invariant definitions

Intro paragraph that is not a node.

| ID | Definition |
| --- | --- |
| INV-1 | Source snapshots are never modified in place; change creates a new version. |
| INV-9 | Review and endorsement are recorded separately; an agent cannot approve its own proposal. |

## Phase 0 contract and test implications

- Cite INV-9 in the agent review tests (T14 and T15). Historical Phase 0 guidance.

## Implications of the 2026-11-02 product definition

Source: product-definition.md.

- **INV-2.** Agents can never modify or delete human-authored whiteboard elements (owner D-9).
- **Reviewer.** The Reviewer applies contributions automatically (owner D-14). Its application is never human review (INV-9).
- **Answering assistant (deferred, owner D-13).** Not in the milestone.
"#;
const DEFINITION: &str = r#"# Product definition

## 3. Whiteboards [Req]

- Agents cannot change human drawings. This is the current meaning of INV-2. [Req, owner D-9]
- Review stays separate (INV-9, INV-30). [Req]
"#;
const DECISIONS: &str = r#"| # | Question | Answer |
| --- | --- | --- |
| 9 | Human board | Agents never write it |
| 13 | Assistant | Deferred |
| 14 | Reviewer | Deterministic |
"#;

fn key(k: &str) -> String {
    format!("doc:{INV}#{k}")
}

fn parsed() -> ParsedDocs {
    let f = |path: &str, text: &str| DocFile {
        path: path.into(),
        text: text.into(),
    };
    parse_docs(&[
        f(INV, FIXTURE),
        f("docs/product-definition.md", DEFINITION),
        f(
            "docs/decisions/product-redefinition-2026-11-02.md",
            DECISIONS,
        ),
    ])
}

fn has(p: &ParsedDocs, t: &str, from: &str, to: &str) -> bool {
    p.edges
        .iter()
        .any(|e| e.edge_type == t && e.from == from && e.to == to)
}

#[test]
fn table_definitions_become_requirements_with_line_provenance() {
    let p = parsed();
    let inv1 = p.nodes.iter().find(|n| n.key == key("INV-1")).unwrap();
    assert_eq!(
        (
            inv1.node_type.as_str(),
            inv1.status.as_deref(),
            inv1.path.as_str(),
            inv1.start_line
        ),
        ("requirement", Some("req"), INV, 7)
    );
    assert!(inv1.title.starts_with("INV-1 Source snapshots"));
    assert!(inv1
        .body
        .contains("Definition: Source snapshots are never modified"));
    assert!(p
        .nodes
        .iter()
        .any(|n| n.key == key("INV-9") && n.title.starts_with("INV-9 ")));
}

#[test]
fn current_implications_use_a_leading_inv_id() {
    let p = parsed();
    let get = |k: &str| p.nodes.iter().find(|n| n.key == key(k)).unwrap();
    let inv2 = get("INV-2");
    assert_eq!(
        (inv2.node_type.as_str(), inv2.status.as_deref()),
        ("requirement", Some("req"))
    );
    assert!(inv2.title.starts_with("INV-2 Agents can never modify"));
    assert_eq!(get("implication-reviewer").status.as_deref(), Some("req"));
    assert_eq!(
        get("implication-answering-assistant-deferred-owner-d-13")
            .status
            .as_deref(),
        Some("deferred")
    );
}

#[test]
fn historical_phase_0_section_and_intro_are_skipped() {
    let p = parsed();
    let from_inv: Vec<_> = p.nodes.iter().filter(|n| n.path == INV).collect();
    assert_eq!(from_inv.len(), 5);
    assert!(!from_inv
        .iter()
        .any(|n| n.body.contains("T14") || n.body.contains("Intro paragraph")));
    assert!(p
        .notes
        .join("\n")
        .contains("Phase 0 contract and test implications"));
}

#[test]
fn inv_citations_and_decisions_are_linked() {
    let p = parsed();
    assert!(has(
        &p,
        "mentions",
        &key("implication-reviewer"),
        &key("INV-9")
    ));
    assert!(has(
        &p,
        "mentions",
        &key("implication-reviewer"),
        "doc:docs/decisions/product-redefinition-2026-11-02.md#D-14"
    ));
    let pd: Vec<_> = p
        .nodes
        .iter()
        .filter(|n| n.path == "docs/product-definition.md")
        .collect();
    let human = pd
        .iter()
        .find(|n| n.body.contains("current meaning of INV-2"))
        .unwrap();
    let review = pd.iter().find(|n| n.body.contains("INV-30")).unwrap();
    assert!(has(&p, "mentions", &human.key, &key("INV-2")));
    assert!(has(&p, "mentions", &review.key, &key("INV-9")));
    let keys: std::collections::HashSet<_> = p.nodes.iter().map(|n| n.key.as_str()).collect();
    assert!(p
        .edges
        .iter()
        .all(|e| keys.contains(e.from.as_str()) && keys.contains(e.to.as_str())));
}

/// Shaped like the retired docs/invariants.md: a long table, plain guidance, and bold leads that
/// name one code, several codes or none.
const FULL_FIXTURE: &str = r#"# Architecture invariant definitions

| ID | Definition |
| --- | --- |
| INV-1 | Source snapshots are never modified in place. |
| INV-9 | An agent cannot approve its own proposal. |
| INV-16 | Auto incorporation requires a valid standing authorization. |
| INV-18 | Automatic incorporation never creates a human-review record. |
| INV-21 | Applied cards cannot reference nonexistent objects. |
| INV-26 | A policy evaluation error never results in incorporation. |

## Phase 0 contract and test implications

- Cite INV-1 in snapshot immutability tests.

## Implications of the 2026-11-02 product definition

- **INV-2.** Agents can never modify human-authored elements (owner D-9).
- **Graph writers (D-17, D-18).** Humans never write graph nodes.
- **INV-30 for views.** Views never present structural checks as verification.
- **INV-16 and INV-26** apply to reviewer auto-apply.
"#;

#[test]
fn a_full_invariants_doc_yields_each_code_once_in_order() {
    let p = parse_docs(&[DocFile {
        path: INV.into(),
        text: FULL_FIXTURE.into(),
    }]);
    let real: Vec<_> = p.nodes.iter().filter(|n| n.path == INV).collect();
    let ids: Vec<&str> = real
        .iter()
        .filter_map(|n| n.key.rsplit_once('#').map(|x| x.1))
        .filter(|id| id.starts_with("INV-") && id[4..].chars().all(|c| c.is_ascii_digit()))
        .collect();
    assert_eq!(
        ids,
        ["INV-1", "INV-9", "INV-16", "INV-18", "INV-21", "INV-26", "INV-2"]
    );
    assert!(real.len() > ids.len());
    assert!(real.iter().all(|n| n.node_type == "requirement"));
}
