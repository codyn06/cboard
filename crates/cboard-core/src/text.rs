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

fn trigrams(s: &str) -> HashSet<[u8; 3]> {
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
    let (ta, tb) = (trigrams(a), trigrams(b));
    let shared = ta.intersection(&tb).count();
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
