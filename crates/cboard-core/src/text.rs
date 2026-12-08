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
