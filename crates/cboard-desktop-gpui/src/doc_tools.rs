//! Pure helpers behind the document editor's Google Docs-style features: Markdown typing
//! shortcuts, Find and Replace over what a document draws, and the word count. No GPUI and no
//! I/O; the view turns these into elements and the ops it writes.

use crate::{doc_text::Rendered, notebooks_model::DocBlock};
use serde_json::{json, Value};
use std::ops::Range;

// ---- Markdown typing shortcuts ---------------------------------------------------------------

/// The block type a typed prefix stands for, and how many characters (prefix and the space) it
/// takes: `# `, `## `, `### ` are headings, `- ` and `* ` a bullet, `1. ` a numbered item, `[] `
/// (or `[ ] `) a task and `> ` a quote.
pub fn markdown_prefix(text: &str) -> Option<(DocBlock, usize)> {
    const PREFIXES: [(&str, DocBlock); 9] = [
        ("# ", DocBlock::Heading(1)),
        ("## ", DocBlock::Heading(2)),
        ("### ", DocBlock::Heading(3)),
        ("- ", DocBlock::List),
        ("* ", DocBlock::List),
        ("1. ", DocBlock::Numbered),
        ("[] ", DocBlock::Task),
        ("[ ] ", DocBlock::Task),
        ("> ", DocBlock::Quote),
    ];
    PREFIXES
        .iter()
        .find(|(p, _)| text.starts_with(p))
        .map(|(p, kind)| (*kind, p.chars().count()))
}

/// Whether a paragraph that was just typed into is a Markdown prefix at the very start, with the
/// caret right after it and the space the last character typed: `before` is the length of the
/// text before that keystroke, in scalars.
pub fn shortcut_fired(text: &str, caret: usize, before: usize) -> Option<(DocBlock, usize)> {
    let (kind, len) = markdown_prefix(text)?;
    let typed = text.chars().count() == before + 1;
    (caret == len && typed && text.chars().nth(len - 1) == Some(' ')).then_some((kind, len))
}

/// `---` on its own (Enter pressed) is a horizontal rule.
pub fn is_divider_text(text: &str) -> bool {
    text.trim() == "---"
}

// ---- Find and Replace ------------------------------------------------------------------------

/// One hit of a search: where it is drawn (bytes of the drawn text) and which scalars of the
/// block's own text it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub block: String,
    pub shown: Range<usize>,
    pub source: Range<usize>,
}

/// Every non-overlapping, case-insensitive occurrence of `query` in the blocks, as drawn (a cite
/// chip shows its label, so a hit overlapping one is skipped: it has no text to change).
pub fn find_hits(blocks: &[(String, Rendered)], query: &str) -> Vec<Hit> {
    let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (id, r) in blocks {
        let hay: Vec<(usize, char)> = r
            .text
            .char_indices()
            .flat_map(|(i, c)| c.to_lowercase().map(move |l| (i, l)))
            .collect();
        let mut at = 0;
        while at + needle.len() <= hay.len() {
            if hay[at..at + needle.len()]
                .iter()
                .zip(&needle)
                .all(|((_, h), n)| h == n)
            {
                let start = hay[at].0;
                let last = hay[at + needle.len() - 1].0;
                let end = last + r.text[last..].chars().next().map_or(0, char::len_utf8);
                at += needle.len();
                if r.chips
                    .iter()
                    .any(|c| c.range.start < end && start < c.range.end)
                {
                    continue;
                }
                let (s, e) = (r.source_char_at(start), r.source_char_at(end));
                if s < e {
                    hits.push(Hit {
                        block: id.clone(),
                        shown: start..end,
                        source: s..e,
                    });
                }
            } else {
                at += 1;
            }
        }
    }
    hits
}

/// The hit after (`forward`) or before `current`, wrapping round; 0 when there are none.
pub fn step_hit(current: usize, len: usize, forward: bool) -> usize {
    match (len, forward) {
        (0, _) => 0,
        (_, true) => (current + 1) % len,
        (_, false) => (current + len - 1) % len,
    }
}

/// "3 of 12", "No results" or an empty string for an empty query.
pub fn hit_counter(query: &str, current: usize, len: usize) -> String {
    match (query.is_empty(), len) {
        (true, _) => String::new(),
        (false, 0) => "No results".to_owned(),
        _ => format!("{} of {len}", current.min(len - 1) + 1),
    }
}

/// The `edit_text` ops that replace `hits` with `with`: one per hit, the later ones of a block
/// first, so an edit never moves the scalars of one still to come and the marks between two hits
/// stay put.
pub fn replace_ops(hits: &[&Hit], with: &str) -> Vec<Value> {
    let mut sorted = hits.to_vec();
    sorted.sort_by(|a, b| (&a.block, b.source.start).cmp(&(&b.block, a.source.start)));
    sorted
        .iter()
        .map(|h| {
            json!({
                "op": "edit_text", "node": h.block, "pos": h.source.start,
                "delete": h.source.end - h.source.start, "insert": with,
            })
        })
        .collect()
}

// ---- Word count ------------------------------------------------------------------------------

/// Words (runs of non-space) and characters (scalars, spaces included) of `texts`.
pub fn doc_stats<'a>(texts: impl IntoIterator<Item = &'a str>) -> (usize, usize) {
    texts.into_iter().fold((0, 0), |(w, c), t| {
        (w + t.split_whitespace().count(), c + t.chars().count())
    })
}

/// "1,204 words · 6,310 characters", or "12 of 1,204 words · 80 of 6,310 characters" for a
/// selection.
pub fn stats_label(words: usize, chars: usize, selected: Option<(usize, usize)>) -> String {
    let word = |n: usize| format!("{} word{}", grouped(n), if n == 1 { "" } else { "s" });
    let ch = |n: usize| format!("{} character{}", grouped(n), if n == 1 { "" } else { "s" });
    match selected {
        Some((sw, sc)) if sc > 0 => format!(
            "{} of {} \u{b7} {} of {}",
            grouped(sw),
            word(words),
            grouped(sc),
            ch(chars)
        ),
        _ => format!("{} \u{b7} {}", word(words), ch(chars)),
    }
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_text::render_spans;
    use cboard_core::notes::Span;

    fn drawn(text: &str) -> Rendered {
        render_spans(&[Span::plain(text)], &|t| t.to_owned())
    }

    #[test]
    fn a_markdown_prefix_picks_the_block_type_and_its_length() {
        for (typed, kind, len) in [
            ("# ", DocBlock::Heading(1), 2),
            ("## ", DocBlock::Heading(2), 3),
            ("### ", DocBlock::Heading(3), 4),
            ("- ", DocBlock::List, 2),
            ("* ", DocBlock::List, 2),
            ("1. ", DocBlock::Numbered, 3),
            ("[] ", DocBlock::Task, 3),
            ("[ ] ", DocBlock::Task, 4),
            ("> ", DocBlock::Quote, 2),
        ] {
            assert_eq!(markdown_prefix(typed), Some((kind, len)), "{typed:?}");
        }
        for plain in ["#", "#hello", "2. x", "-", "text # ", "#### "] {
            assert_eq!(markdown_prefix(plain), None, "{plain:?}");
        }
    }

    #[test]
    fn a_shortcut_fires_only_on_the_space_just_typed_at_the_start() {
        // "#" then Space: the text grew by one and the caret is after the space.
        assert_eq!(shortcut_fired("# ", 2, 1), Some((DocBlock::Heading(1), 2)));
        // Text after the prefix stays: the caret is right behind the prefix.
        assert_eq!(shortcut_fired("- rest", 2, 5), Some((DocBlock::List, 2)));
        // A caret elsewhere, or a paste or delete (length not one more), never converts.
        assert_eq!(shortcut_fired("# rest", 6, 5), None);
        assert_eq!(shortcut_fired("# ", 2, 0), None);
        assert_eq!(shortcut_fired("# ", 2, 5), None);
        assert_eq!(shortcut_fired("1. ", 3, 2), Some((DocBlock::Numbered, 3)));
    }

    #[test]
    fn three_dashes_are_a_divider_only_alone() {
        assert!(is_divider_text("---"));
        assert!(is_divider_text(" --- "));
        assert!(!is_divider_text("--"));
        assert!(!is_divider_text("---a"));
        assert!(!is_divider_text("- - -"));
    }

    #[test]
    fn find_is_case_insensitive_and_non_overlapping_and_names_the_scalars() {
        let blocks = [
            ("a".to_owned(), drawn("Cat and cat")),
            ("b".to_owned(), drawn("aaaa")),
            ("c".to_owned(), drawn("caf\u{e9} \u{c9}t\u{e9}")),
        ];
        let hits = find_hits(&blocks, "cat");
        assert_eq!(hits.len(), 2);
        assert_eq!(
            (hits[0].shown.clone(), hits[0].source.clone()),
            (0..3, 0..3)
        );
        assert_eq!(hits[1].source, 8..11);
        assert_eq!(
            find_hits(&blocks, "aa").len(),
            2,
            "overlaps are not counted twice"
        );
        assert!(find_hits(&blocks, "").is_empty());
        // Scalars, not bytes: the second hit starts after four scalars and five bytes.
        let hits = find_hits(&blocks, "\u{e9}");
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].block, "c");
        assert_eq!(hits[0].source, 3..4);
        assert_eq!(hits[0].shown, 3..5);
        assert_eq!(hits[1].source, 5..6);
    }

    #[test]
    fn a_hit_inside_a_cite_chip_is_skipped() {
        let spans = [Span::plain("see [[cite:abc]] and abc")];
        let r = render_spans(&spans, &|_| "abc label".to_owned());
        let hits = find_hits(&[("a".into(), r)], "abc");
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].source, 21..24);
    }

    #[test]
    fn stepping_wraps_and_the_counter_reads_n_of_m() {
        assert_eq!(step_hit(0, 3, true), 1);
        assert_eq!(step_hit(2, 3, true), 0);
        assert_eq!(step_hit(0, 3, false), 2);
        assert_eq!(step_hit(0, 0, true), 0);
        assert_eq!(hit_counter("", 0, 0), "");
        assert_eq!(hit_counter("x", 0, 0), "No results");
        assert_eq!(hit_counter("x", 1, 4), "2 of 4");
        assert_eq!(hit_counter("x", 9, 4), "4 of 4");
    }

    #[test]
    fn replace_all_edits_later_hits_first_so_positions_hold() {
        let hits = [
            Hit {
                block: "a".into(),
                shown: 0..0,
                source: 0..3,
            },
            Hit {
                block: "a".into(),
                shown: 0..0,
                source: 8..11,
            },
            Hit {
                block: "b".into(),
                shown: 0..0,
                source: 1..2,
            },
        ];
        let refs: Vec<&Hit> = hits.iter().collect();
        let ops = replace_ops(&refs, "dog!");
        let at: Vec<(String, u64, u64)> = ops
            .iter()
            .map(|o| {
                (
                    o["node"].as_str().unwrap().to_owned(),
                    o["pos"].as_u64().unwrap(),
                    o["delete"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            at,
            [("a".into(), 8, 3), ("a".into(), 0, 3), ("b".into(), 1, 1)]
        );
        assert!(ops
            .iter()
            .all(|o| o["insert"] == "dog!" && o["op"] == "edit_text"));
    }

    #[test]
    fn counts_words_and_characters() {
        assert_eq!(doc_stats(["one two", "", "  three\nfour  "]), (4, 21));
        assert_eq!(doc_stats(std::iter::empty()), (0, 0));
        assert_eq!(stats_label(1, 3, None), "1 word \u{b7} 3 characters");
        assert_eq!(
            stats_label(1204, 6310, None),
            "1,204 words \u{b7} 6,310 characters"
        );
        assert_eq!(
            stats_label(1204, 6310, Some((2, 11))),
            "2 of 1,204 words \u{b7} 11 of 6,310 characters"
        );
        assert_eq!(
            stats_label(5, 20, Some((0, 0))),
            "5 words \u{b7} 20 characters"
        );
    }
}
