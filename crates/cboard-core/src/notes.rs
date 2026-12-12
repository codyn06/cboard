//! Pure op builders for the Unified Notes editor (#283): Enter splits a `RichBlock`, Backspace at
//! its start merges it into the previous one. Marks travel with the text they cover. Positions are
//! Unicode scalars, as in [`SceneOp::EditText`].

use crate::scene::{RichBlockKind, SceneNodeKind, SceneOp, TEXT_MARKS};
use serde_json::{json, Map, Value};

/// A run of text with the marks it carries (one entry of a Loro rich-text delta).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Span {
    pub text: String,
    pub marks: Map<String, Value>,
}

impl Span {
    pub fn plain(text: &str) -> Self {
        Self {
            text: text.into(),
            marks: Map::new(),
        }
    }
}

/// The spans of a rich-text delta (`[{"insert": "...", "attributes": {...}}]`). Entries without a
/// string `insert` are skipped; null and `false` attributes count as unmarked.
pub fn spans_from_delta(delta: &Value) -> Vec<Span> {
    delta
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let text = d.get("insert")?.as_str()?.to_owned();
            let marks = d
                .get("attributes")
                .and_then(Value::as_object)
                .map(|a| {
                    a.iter()
                        .filter(|(_, v)| !v.is_null() && **v != Value::Bool(false))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                })
                .unwrap_or_default();
            Some(Span { text, marks })
        })
        .collect()
}

/// Number of Unicode scalars in `spans`.
pub fn spans_len(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.text.chars().count()).sum()
}

/// The spans from scalar `at` to the end.
fn tail(spans: &[Span], at: usize) -> Vec<Span> {
    let mut pos = 0;
    let mut out = Vec::new();
    for s in spans {
        let n = s.text.chars().count();
        if pos + n > at {
            let skip = at.saturating_sub(pos);
            out.push(Span {
                text: s.text.chars().skip(skip).collect(),
                marks: s.marks.clone(),
            });
        }
        pos += n;
    }
    out
}

/// `Mark` ops re-applying the marks of `spans` to `node`, starting at scalar `offset`. Keys in
/// `clear` that a span lacks are unmarked (value null) over that span, so text inserted after a
/// marked character does not keep the mark it inherited.
fn mark_ops(node: &str, spans: &[Span], offset: usize, clear: &[String]) -> Vec<SceneOp> {
    let mut ops = Vec::new();
    let mut pos = offset;
    for s in spans {
        let n = s.text.chars().count();
        if n > 0 {
            for (k, v) in &s.marks {
                if TEXT_MARKS.contains(&k.as_str()) {
                    ops.push(SceneOp::Mark {
                        node: node.into(),
                        start: pos,
                        end: pos + n,
                        key: k.clone(),
                        value: v.clone(),
                    });
                }
            }
            for k in clear.iter().filter(|k| !s.marks.contains_key(*k)) {
                ops.push(SceneOp::Mark {
                    node: node.into(),
                    start: pos,
                    end: pos + n,
                    key: k.clone(),
                    value: Value::Null,
                });
            }
        }
        pos += n;
    }
    ops
}

/// Ops for Enter at scalar `at` in `block` (child `index` of `parent`): a new `RichBlock`
/// (`client_id`) at `index + 1` holding the tail's text and marks, then the tail deleted from
/// `block`. The new block keeps the kind, except that a heading continues as a paragraph.
pub fn split_block_ops(
    block: &str,
    parent: &str,
    index: usize,
    kind: Option<RichBlockKind>,
    spans: &[Span],
    at: usize,
    client_id: &str,
) -> Vec<SceneOp> {
    let len = spans_len(spans);
    let at = at.min(len);
    let rest = tail(spans, at);
    let next_kind = match kind {
        Some(RichBlockKind::Heading) | None => RichBlockKind::Paragraph,
        Some(k) => k,
    };
    let mut meta = Map::new();
    meta.insert("block".into(), json!(next_kind));
    let text: String = rest.iter().map(|s| s.text.as_str()).collect();
    let new_ref = format!("${client_id}");
    let mut ops = vec![SceneOp::Create {
        kind: SceneNodeKind::RichBlock,
        parent: Some(parent.into()),
        index: Some(index + 1),
        client_id: Some(client_id.into()),
        meta,
        text: (!text.is_empty()).then_some(text),
    }];
    ops.extend(mark_ops(&new_ref, &rest, 0, &[]));
    if len > at {
        ops.push(SceneOp::EditText {
            node: block.into(),
            pos: at,
            delete: len - at,
            insert: String::new(),
        });
    }
    ops
}

/// Ops for Backspace at the start of `cur`: its text and marks appended to `prev`, then `cur`
/// deleted. Marks that `prev`'s last character would extend over the appended text are cleared.
pub fn merge_block_ops(
    prev: &str,
    prev_spans: &[Span],
    cur: &str,
    cur_spans: &[Span],
) -> Vec<SceneOp> {
    let prev_len = spans_len(prev_spans);
    let text: String = cur_spans.iter().map(|s| s.text.as_str()).collect();
    let mut ops = Vec::new();
    if !text.is_empty() {
        ops.push(SceneOp::EditText {
            node: prev.into(),
            pos: prev_len,
            delete: 0,
            insert: text,
        });
        let inherited: Vec<String> = prev_spans
            .iter()
            .rev()
            .find(|s| !s.text.is_empty())
            .map(|s| s.marks.keys().cloned().collect())
            .unwrap_or_default();
        ops.extend(mark_ops(prev, cur_spans, prev_len, &inherited));
    }
    ops.push(SceneOp::Delete { node: cur.into() });
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bold(t: &str) -> Span {
        let mut marks = Map::new();
        marks.insert("bold".into(), json!(true));
        Span {
            text: t.into(),
            marks,
        }
    }

    #[test]
    fn delta_spans_skip_unmarked_attributes() {
        let d = json!([
            {"insert": "ab", "attributes": {"bold": true, "italic": null, "code": false}},
            {"insert": "c"},
            {"retain": 3}
        ]);
        assert_eq!(spans_from_delta(&d), vec![bold("ab"), Span::plain("c")]);
        assert!(spans_from_delta(&json!(null)).is_empty());
    }

    #[test]
    fn split_moves_the_tail_with_its_marks() {
        let spans = vec![Span::plain("a\u{1F600}"), bold("bc")];
        let ops = split_block_ops(
            "1@1",
            "2@1",
            3,
            Some(RichBlockKind::Heading),
            &spans,
            3,
            "s",
        );
        assert_eq!(ops.len(), 3);
        match &ops[0] {
            SceneOp::Create {
                parent,
                index,
                meta,
                text,
                client_id,
                ..
            } => {
                assert_eq!(parent.as_deref(), Some("2@1"));
                assert_eq!(*index, Some(4));
                assert_eq!(
                    meta["block"], "paragraph",
                    "a heading continues as a paragraph"
                );
                assert_eq!(text.as_deref(), Some("c"));
                assert_eq!(client_id.as_deref(), Some("s"));
            }
            o => panic!("{o:?}"),
        }
        assert_eq!(
            ops[1],
            SceneOp::Mark {
                node: "$s".into(),
                start: 0,
                end: 1,
                key: "bold".into(),
                value: json!(true)
            }
        );
        assert_eq!(
            ops[2],
            SceneOp::EditText {
                node: "1@1".into(),
                pos: 3,
                delete: 1,
                insert: String::new()
            }
        );
        // At the end: an empty new block and nothing deleted.
        let ops = split_block_ops("1@1", "2@1", 0, Some(RichBlockKind::List), &spans, 99, "s");
        assert_eq!(ops.len(), 1);
        match &ops[0] {
            SceneOp::Create { meta, text, .. } => {
                assert_eq!(meta["block"], "list");
                assert_eq!(*text, None);
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn merge_appends_and_clears_inherited_marks() {
        let prev = vec![Span::plain("x"), bold("y")];
        let cur = vec![Span::plain("p"), bold("q")];
        let ops = merge_block_ops("1@1", &prev, "2@1", &cur);
        assert_eq!(
            ops,
            vec![
                SceneOp::EditText {
                    node: "1@1".into(),
                    pos: 2,
                    delete: 0,
                    insert: "pq".into()
                },
                SceneOp::Mark {
                    node: "1@1".into(),
                    start: 2,
                    end: 3,
                    key: "bold".into(),
                    value: Value::Null
                },
                SceneOp::Mark {
                    node: "1@1".into(),
                    start: 3,
                    end: 4,
                    key: "bold".into(),
                    value: json!(true)
                },
                SceneOp::Delete { node: "2@1".into() },
            ]
        );
        assert_eq!(
            merge_block_ops("1@1", &prev, "2@1", &[]),
            vec![SceneOp::Delete { node: "2@1".into() }],
            "an empty block is just removed"
        );
    }
}
