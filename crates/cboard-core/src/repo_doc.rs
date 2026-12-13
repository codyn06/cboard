//! Block keys of repo-backed Markdown (#312): the anchor contract between ink stored in the scene
//! and a `.md` file the scene never modifies. A stroke under a `RepoDoc` stores the key of the
//! block it was drawn next to in its `anchor` meta. Editing a block changes its key, and the stroke
//! then falls back to its saved page position.

use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// One block of a Markdown document: its key and byte range in the original text (trailing line
/// break excluded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdBlock {
    pub key: String,
    pub start: usize,
    pub end: usize,
}

/// Opening fence of a code block: up to three spaces, then three or more backticks or tildes.
fn fence_open(line: &str) -> Option<(char, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let c = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = rest.chars().take_while(|x| *x == c).count();
    (n >= 3).then_some((c, n))
}

/// Whether `line` closes a fence opened with `n` `c` characters.
fn fence_close(line: &str, (c, n): (char, usize)) -> bool {
    fence_open(line).is_some_and(|(c2, n2)| c2 == c && n2 >= n)
        && line.trim().chars().all(|x| x == c)
}

/// An ATX heading: up to three spaces, one to six `#`, then a space or the end of the line.
fn is_heading(line: &str) -> bool {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    let n = rest.bytes().take_while(|b| *b == b'#').count();
    (1..=6).contains(&n)
        && rest[n..]
            .chars()
            .next()
            .is_none_or(|c| c == ' ' || c == '\t')
}

/// First 16 hex digits of SHA-256 over the block with line ends normalized to `\n` and trailing
/// whitespace trimmed from each line.
fn block_hash(block: &str) -> String {
    let normalized: Vec<&str> = block.lines().map(str::trim_end).collect();
    Sha256::digest(normalized.join("\n").as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The blocks of `text` in order. Blocks are separated by blank lines; an ATX heading is a block
/// of its own; a fenced code block is one block up to its closing fence (or the end of the text).
/// Identical blocks get distinct keys: the second occurrence gets `~2`, the third `~3`, and so on.
pub fn md_block_keys(text: &str) -> Vec<MdBlock> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut cur: Option<(usize, usize)> = None;
    let mut fence: Option<(char, usize)> = None;
    let mut pos = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\n', '\r']);
        let (start, end) = (pos, pos + line.len());
        pos += raw.len();
        if let Some(f) = fence {
            if let Some(c) = cur.as_mut() {
                c.1 = end;
            }
            if fence_close(line, f) {
                fence = None;
                ranges.extend(cur.take());
            }
            continue;
        }
        if line.trim().is_empty() {
            ranges.extend(cur.take());
        } else if let Some(f) = fence_open(line) {
            ranges.extend(cur.take());
            cur = Some((start, end));
            fence = Some(f);
        } else if is_heading(line) {
            ranges.extend(cur.take());
            ranges.push((start, end));
        } else {
            match cur.as_mut() {
                Some(c) => c.1 = end,
                None => cur = Some((start, end)),
            }
        }
    }
    ranges.extend(cur);
    let mut seen: HashMap<String, usize> = HashMap::new();
    ranges
        .into_iter()
        .map(|(start, end)| {
            let hash = block_hash(&text[start..end]);
            let n = seen.entry(hash.clone()).or_insert(0);
            *n += 1;
            let key = if *n == 1 { hash } else { format!("{hash}~{n}") };
            MdBlock { key, start, end }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts<'a>(text: &'a str, blocks: &[MdBlock]) -> Vec<&'a str> {
        blocks.iter().map(|b| &text[b.start..b.end]).collect()
    }

    fn keys(blocks: &[MdBlock]) -> Vec<String> {
        blocks.iter().map(|b| b.key.clone()).collect()
    }

    #[test]
    fn empty_and_blank_input_has_no_blocks() {
        assert!(md_block_keys("").is_empty());
        assert!(md_block_keys("\n \n\t\n").is_empty());
    }

    #[test]
    fn blank_lines_split_blocks_and_headings_stand_alone() {
        let t = "# Title\nIntro line one\nline two\n\n## Next\nBody\n";
        let b = md_block_keys(t);
        assert_eq!(
            texts(t, &b),
            ["# Title", "Intro line one\nline two", "## Next", "Body"]
        );
        assert!(b.iter().all(|x| x.key.len() == 16));
        // Not headings: no space after the hashes, seven hashes, four-space indent.
        let t = "#tag\n####### seven\n    # code";
        assert_eq!(md_block_keys(t).len(), 1);
    }

    #[test]
    fn crlf_and_trailing_spaces_do_not_change_keys() {
        let lf = md_block_keys("# A\npara one\npara two\n\nend\n");
        let crlf = md_block_keys("# A\r\npara one  \r\npara two\r\n\r\nend\r\n");
        assert_eq!(keys(&lf), keys(&crlf));
    }

    #[test]
    fn offsets_slice_exact_blocks_in_crlf_and_multibyte_text() {
        let t = "# Café\r\nline 😀 one\r\nline two\r\n\r\nénd";
        let b = md_block_keys(t);
        assert_eq!(texts(t, &b), ["# Café", "line 😀 one\r\nline two", "énd"]);
        assert!(b.iter().all(|x| !t[x.start..x.end].ends_with('\r')));
        assert_eq!((b[2].start, b[2].end), (t.len() - "énd".len(), t.len()));
        // The same blocks with LF endings have the same keys.
        let lf = md_block_keys(&t.replace("\r\n", "\n"));
        assert_eq!(keys(&b), keys(&lf));
    }

    #[test]
    fn duplicate_blocks_get_distinct_keys() {
        let b = md_block_keys("same\n\nsame\n\nother\n\nsame");
        let k = keys(&b);
        assert_eq!(k[1], format!("{}~2", k[0]));
        assert_eq!(k[3], format!("{}~3", k[0]));
        assert_ne!(k[2], k[0]);
    }

    #[test]
    fn a_fence_with_blank_lines_is_one_block() {
        let t = "before\n```rust\nfn a() {}\n\n# not a heading\n```\nafter";
        let b = md_block_keys(t);
        assert_eq!(
            texts(t, &b),
            [
                "before",
                "```rust\nfn a() {}\n\n# not a heading\n```",
                "after"
            ]
        );
        // A shorter or different fence does not close it; an unterminated fence runs to the end.
        let t = "~~~~\nx\n~~~\n````\n\ny";
        assert_eq!(texts(t, &md_block_keys(t)), [t]);
    }

    #[test]
    fn editing_one_block_changes_only_its_key() {
        let a = md_block_keys("# H\n\nfirst\n\nsecond\n");
        let b = md_block_keys("# H\n\nfirst, edited\n\nsecond\n");
        let (ka, kb) = (keys(&a), keys(&b));
        assert_eq!(ka[0], kb[0]);
        assert_ne!(ka[1], kb[1]);
        assert_eq!(ka[2], kb[2]);
    }

    #[test]
    fn a_heading_without_a_blank_line_after_it_still_splits() {
        let t = "## Plan\n- one\n- two";
        assert_eq!(texts(t, &md_block_keys(t)), ["## Plan", "- one\n- two"]);
    }
}
