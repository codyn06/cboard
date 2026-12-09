//! Text functions shared with SQL: `norm_title` and pg_trgm-compatible `similarity`
//! (search.md sections 5.1 and 5.4).

use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

/// NFKC, Unicode lowercase, trim, collapse whitespace runs to one space
/// (contributions.ts `normalize()`).
pub fn norm_title(s: &str) -> String {
    let n: String = s.nfkc().collect::<String>().to_lowercase();
    n.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `String.prototype.trim` of the Node API: strips Unicode white space and the BOM (the Postgres
/// `btrim` the functions applied afterwards only ever saw already-trimmed input).
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// JavaScript `string.length`: UTF-16 code units. The Node validators count these so they are never
/// looser than the database.
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The Unicode-scalar index (what scene `EditText`/`Mark` count) of UTF-16 offset `u16_off`
/// (what the DOM counts). An offset inside a surrogate pair maps to that character; an offset past
/// the end clamps to the scalar length.
pub fn utf16_to_scalar(s: &str, u16_off: usize) -> usize {
    let mut units = 0;
    for (i, c) in s.chars().enumerate() {
        units += c.len_utf16();
        if units > u16_off {
            return i;
        }
    }
    s.chars().count()
}

/// The UTF-16 offset of Unicode-scalar index `idx`; an index past the end clamps to the UTF-16 length.
pub fn scalar_to_utf16(s: &str, idx: usize) -> usize {
    s.chars().take(idx).map(char::len_utf16).sum()
}

/// pg_trgm trigram set of `s` in the C locale: ASCII-lowercased, split into alphanumeric words, each
/// padded with two leading spaces and one trailing space.
pub fn trigrams(s: &str) -> HashSet<[u8; 3]> {
    let mut set = HashSet::new();
    let lower = s.to_ascii_lowercase();
    for w in lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let padded = [b"  ", w.as_bytes(), b" "].concat();
        for t in padded.windows(3) {
            set.insert([t[0], t[1], t[2]]);
        }
    }
    set
}

/// pg_trgm `similarity` in the C locale: f32 Jaccard over trigram sets, widened to f64.
pub fn similarity(a: &str, b: &str) -> f64 {
    similarity_sets(&trigrams(a), &trigrams(b))
}

/// `similarity` over precomputed trigram sets. The division stays in f32 as in pg_trgm: 22/25 is
/// 0.879999995 here, below a 0.88 threshold, and callers comparing with `>= 0.88` rely on that.
pub fn similarity_sets(ta: &HashSet<[u8; 3]>, tb: &HashSet<[u8; 3]>) -> f64 {
    let (ta, tb) = if ta.len() <= tb.len() {
        (ta, tb)
    } else {
        (tb, ta)
    };
    let shared = ta.iter().filter(|t| tb.contains(*t)).count();
    let union = ta.len() + tb.len() - shared;
    if union == 0 || shared == 0 {
        return 0.0;
    }
    f64::from(shared as f32 / union as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn utf16_and_scalar_offsets_convert_both_ways() {
        // ASCII and BMP: one unit per character.
        for s in ["hello", "héllo wörld", "日本語"] {
            for i in 0..=s.chars().count() {
                assert_eq!(utf16_to_scalar(s, scalar_to_utf16(s, i)), i, "{s} {i}");
            }
        }
        // Astral (surrogate pairs): "a😀b🎉" is 4 scalars, 6 UTF-16 units.
        let s = "a\u{1F600}b\u{1F389}";
        assert_eq!(scalar_to_utf16(s, 0), 0);
        assert_eq!(scalar_to_utf16(s, 1), 1);
        assert_eq!(scalar_to_utf16(s, 2), 3);
        assert_eq!(scalar_to_utf16(s, 3), 4);
        assert_eq!(scalar_to_utf16(s, 4), 6);
        assert_eq!(utf16_to_scalar(s, 3), 2);
        assert_eq!(utf16_to_scalar(s, 6), 4);
        assert_eq!(
            utf16_to_scalar(s, 2),
            1,
            "inside a pair maps to that character"
        );
        assert_eq!(utf16_to_scalar(s, 5), 3);
        // Out of range clamps to the end.
        assert_eq!(utf16_to_scalar(s, 99), 4);
        assert_eq!(scalar_to_utf16(s, 99), 6);
        assert_eq!(utf16_to_scalar("", 3), 0);
    }

    #[test]
    fn js_trim_and_utf16_len_follow_javascript() {
        assert_eq!(js_trim("\u{feff}\t a b \n\u{a0}"), "a b");
        assert_eq!(utf16_len("a\u{1F600}"), 3);
    }

    #[test]
    fn similarity_matches_all_postgres_pairs() {
        let v: Value = serde_json::from_str(include_str!("../tests/fixtures/pairs.json")).unwrap();
        let pairs = v["pairs"].as_array().unwrap();
        assert!(pairs.len() >= 40);
        for p in pairs {
            let (a, b) = (p["a"].as_str().unwrap(), p["b"].as_str().unwrap());
            assert_eq!(similarity(a, b), p["similarity"].as_f64().unwrap(), "{p}");
            assert_eq!(norm_title(p["raw_a"].as_str().unwrap()), a);
            assert_eq!(norm_title(p["raw_b"].as_str().unwrap()), b);
        }
    }

    #[test]
    fn edge_cases() {
        assert_eq!(similarity("", ""), 0.0);
        assert_eq!(similarity("x", ""), 0.0);
        assert_eq!(similarity("ab", "abc"), f64::from(2.0_f32 / 5.0));
        assert_eq!(norm_title("  Ｈello \t World  "), "hello world");
    }
}
