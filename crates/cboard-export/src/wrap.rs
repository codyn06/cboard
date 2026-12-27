//! Breaking a paragraph into lines as the screen does: at spaces, between CJK characters, and
//! inside a word only when the word alone is too wide.

/// Whether a line may break on either side of `c` even without a space.
fn breaks_anywhere(c: char) -> bool {
    matches!(c,
        '\u{2e80}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7af}'
        | '\u{f900}'..='\u{faff}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{20000}'..='\u{3ffff}')
}

/// The parts a line can break between, each with the spaces before it: `(spaces, run)`.
pub fn parts(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let (mut spaces, mut start) = (0, None);
    for (i, c) in text.char_indices() {
        if c == ' ' || breaks_anywhere(c) {
            if let Some(from) = start.take() {
                out.push((spaces, &text[from..i]));
                spaces = 0;
            }
            if c == ' ' {
                spaces += 1;
            } else {
                out.push((spaces, &text[i..i + c.len_utf8()]));
                spaces = 0;
            }
        } else {
            start.get_or_insert(i);
        }
    }
    if let Some(from) = start {
        out.push((spaces, &text[from..]));
    }
    out
}

/// The lines of one paragraph (no newlines) at most `max` wide. `width` measures a run without
/// spaces.
pub fn lines(text: &str, max: f64, space: f64, width: &dyn Fn(&str) -> f64) -> Vec<String> {
    let mut out = Vec::new();
    let (mut line, mut used) = (String::new(), 0.0);
    for (spaces, run) in parts(text) {
        let gap = spaces as f64 * space;
        let wide = width(run);
        if used + gap + wide <= max {
            line.extend(std::iter::repeat_n(' ', spaces));
            line.push_str(run);
            used += gap + wide;
            continue;
        }
        if !line.is_empty() {
            out.push(std::mem::take(&mut line));
        }
        used = 0.0;
        if wide <= max {
            line.push_str(run);
            used = wide;
            continue;
        }
        for c in run.chars() {
            let w = width(c.encode_utf8(&mut [0; 4]));
            if used + w > max && !line.is_empty() {
                out.push(std::mem::take(&mut line));
                used = 0.0;
            }
            line.push(c);
            used += w;
        }
    }
    out.push(line);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(text: &str, max: f64) -> Vec<String> {
        // Every character is 10 wide.
        lines(text, max, 10.0, &|w| w.chars().count() as f64 * 10.0)
    }

    #[test]
    fn words_move_down_whole_and_trailing_spaces_do_not_count() {
        assert_eq!(wrap("aaa bbb ccc", 70.0), ["aaa bbb", "ccc"]);
        assert_eq!(wrap("aaa bbb", 69.0), ["aaa", "bbb"]);
        assert_eq!(wrap("  a  b", 100.0), ["  a  b"]);
        assert_eq!(wrap("", 70.0), [""]);
    }

    #[test]
    fn a_word_too_wide_on_its_own_is_broken() {
        assert_eq!(wrap("ab cdefgh i", 30.0), ["ab", "cde", "fgh", "i"]);
        assert_eq!(
            wrap("abc", 1.0),
            ["a", "b", "c"],
            "one character always fits"
        );
    }

    #[test]
    fn cjk_breaks_between_any_two_characters() {
        assert_eq!(wrap("ab 漢字漢字", 50.0), ["ab 漢字", "漢字"]);
    }
}
