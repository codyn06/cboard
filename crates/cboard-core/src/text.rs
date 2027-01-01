//! Text functions shared with SQL: `norm_title` and pg_trgm-compatible `similarity`
//! (search.md sections 5.1 and 5.4).

use std::cell::RefCell;
use unicode_normalization::UnicodeNormalization;

/// NFKC, Unicode lowercase, trim, collapse whitespace runs to one space
/// (contributions.ts `normalize()`).
pub fn norm_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    norm_title_into(s, &mut out);
    out
}

/// `norm_title` into `out`, replacing its content, so that a loop over titles can reuse one buffer.
pub fn norm_title_into(s: &str, out: &mut String) {
    fn join(s: &str, out: &mut String) {
        out.clear();
        for word in s.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
    }
    if s.is_ascii() {
        // NFKC leaves ASCII as it is.
        join(s, out);
        out.make_ascii_lowercase();
    } else {
        join(&s.nfkc().collect::<String>().to_lowercase(), out);
    }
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

/// Three characters of a padded word, as a base-37 number below `TRIGRAMS`: space, 0-9, a-z.
pub type Trigram = u16;
pub const TRIGRAMS: usize = 37 * 37 * 37;

/// The base-37 digit of each byte.
const DIGITS: [u8; 256] = {
    let mut digits = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        digits[byte] = match byte as u8 {
            b @ b'0'..=b'9' => b - b'0' + 1,
            b @ b'a'..=b'z' => b - b'a' + 11,
            b @ b'A'..=b'Z' => b - b'A' + 11,
            _ => 0,
        };
        byte += 1;
    }
    digits
};

/// Calls `each` with every pg_trgm trigram of `s` in the C locale, repeats included: `s` is
/// ASCII-lowercased and split into alphanumeric words, each padded with two leading spaces and one
/// trailing space.
pub fn each_trigram(s: &str, mut each: impl FnMut(Trigram)) {
    // The two characters before the current one; 0 is a space.
    let (mut a, mut b) = (0, 0);
    for byte in s.bytes().chain(std::iter::once(b' ')) {
        let c = u16::from(DIGITS[usize::from(byte)]);
        if c != 0 {
            each((a * 37 + b) * 37 + c);
            (a, b) = (b, c);
        } else if b != 0 {
            each((a * 37 + b) * 37);
            (a, b) = (0, 0);
        }
    }
}

/// The trigram set of `s` (see `each_trigram`): sorted, without repeats.
pub fn trigrams(s: &str) -> Vec<Trigram> {
    let mut set = Vec::with_capacity(s.len() + 2);
    each_trigram(s, |t| set.push(t));
    set.sort_unstable();
    set.dedup();
    set
}

/// pg_trgm `similarity` in the C locale: f32 Jaccard over trigram sets, widened to f64.
pub fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (trigrams(a), trigrams(b));
    let shared = a.iter().filter(|t| b.binary_search(t).is_ok()).count();
    jaccard(shared, a.len(), b.len())
}

/// The similarity of two trigram sets of sizes `a` and `b` that share `shared` trigrams. The
/// division stays in f32 as in pg_trgm: 22/25 is 0.879999995 here, below a 0.88 threshold, and
/// callers comparing with `>= 0.88` rely on that.
pub fn jaccard(shared: usize, a: usize, b: usize) -> f64 {
    if shared == 0 {
        return 0.0;
    }
    f64::from(shared as f32 / (a + b - shared) as f32)
}

/// One side of `similarity`, prepared once to be compared with many strings.
///
/// INV: `Probe::new(a).similarity(b) == similarity(a, b)`, bit for bit, for all `a` and `b`.
pub struct Probe {
    /// One bit per trigram of the set.
    bits: Box<[u64; TRIGRAMS.div_ceil(64)]>,
    len: usize,
}

impl Probe {
    pub fn new(s: &str) -> Self {
        let mut bits = Box::new([0u64; TRIGRAMS.div_ceil(64)]);
        let mut len = 0;
        each_trigram(s, |t| {
            let (word, bit) = (usize::from(t / 64), 1 << (t % 64));
            len += usize::from(bits[word] & bit == 0);
            bits[word] |= bit;
        });
        Self { bits, len }
    }

    fn has(&self, t: Trigram) -> bool {
        self.bits[usize::from(t / 64)] & (1 << (t % 64)) != 0
    }

    pub fn similarity(&self, s: &str) -> f64 {
        // One pass: a second bit set counts each distinct trigram once, so nothing is sorted.
        SEEN.with_borrow_mut(|seen| {
            let (mut len, mut shared) = (0, 0);
            each_trigram(s, |t| {
                let (word, bit) = (usize::from(t / 64), 1 << (t % 64));
                let new = usize::from(seen[word] & bit == 0);
                seen[word] |= bit;
                len += new;
                shared += new & usize::from(self.has(t));
            });
            seen.fill(0);
            jaccard(shared, len, self.len)
        })
    }
}

thread_local! {
    /// Scratch of `Probe::similarity`. INV: all zero between calls.
    static SEEN: RefCell<Box<[u64; TRIGRAMS.div_ceil(64)]>> =
        RefCell::new(Box::new([0; TRIGRAMS.div_ceil(64)]));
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

    /// The plain definition: windows of three bytes over padded words.
    fn trigrams_by_definition(s: &str) -> Vec<Trigram> {
        let digit = |b: &u8| {
            let at = b" 0123456789abcdefghijklmnopqrstuvwxyz"
                .iter()
                .position(|x| x == b);
            at.unwrap() as u16
        };
        let mut set = std::collections::BTreeSet::new();
        for word in s
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            for t in format!("  {word} ").as_bytes().windows(3) {
                set.insert((digit(&t[0]) * 37 + digit(&t[1])) * 37 + digit(&t[2]));
            }
        }
        set.into_iter().collect()
    }

    #[test]
    fn trigrams_match_their_definition() {
        let crafted = [
            "",
            " ",
            "a",
            "Z9",
            "a b",
            "--a--",
            "aaaa",
            "Ab-AB",
            "zzz zzz",
            "0",
            "x\0y",
            "日本語",
            "é",
            "aéb",
            "Überblick ab",
            "\u{212a}elvin",
            "a\u{1F600}b",
            "\u{b}a\u{b}",
        ];
        for s in crafted {
            assert_eq!(trigrams(s), trigrams_by_definition(s), "{s:?}");
        }
        // Strings over every ASCII character and some longer ones.
        let mut state = 275u64;
        for _ in 0..2_000 {
            let mut s = String::new();
            for _ in 0..state % 60 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695);
                let n = (state >> 33) as u32;
                s.push(char::from_u32(n % if n.is_multiple_of(7) { 0x250 } else { 0x80 }).unwrap());
            }
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695)
                >> 1;
            assert_eq!(trigrams(&s), trigrams_by_definition(&s), "{s:?}");
            // The ASCII path of norm_title gives what the general one does.
            let general: String = s.nfkc().collect::<String>().to_lowercase();
            let general = general.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(norm_title(&s), general, "{s:?}");
        }
        assert!(trigrams("zzz").iter().all(|t| usize::from(*t) < TRIGRAMS));
    }

    #[test]
    fn probe_equals_similarity() {
        let check = |a: &str, b: &str| {
            let (got, want) = (Probe::new(a).similarity(b), similarity(a, b));
            assert_eq!(got.to_bits(), want.to_bits(), "{a:?} {b:?}");
        };
        let v: Value = serde_json::from_str(include_str!("../tests/fixtures/pairs.json")).unwrap();
        for p in v["pairs"].as_array().unwrap() {
            let (a, b) = (p["a"].as_str().unwrap(), p["b"].as_str().unwrap());
            check(a, b);
            check(b, a);
        }
        // Lengths around and far beyond any fixed buffer, with many and few distinct trigrams.
        let long: String = (0..400).map(|i| format!("w{i} ")).collect();
        let repeats = "ab ".repeat(500);
        let mut crafted = vec!["", " ", "a", "ab", "abc", "--", "aaaa", "zzz zzz", "Ab-AB"];
        crafted.extend(["é", "aéb", "日本語", "a\u{1F600}b", "x\0y", &long, &repeats]);
        let edges: Vec<String> = (250..262).map(|n| "q".repeat(n)).collect();
        crafted.extend(edges.iter().map(String::as_str));
        for a in &crafted {
            for b in &crafted {
                check(a, b);
            }
        }
        let mut state = 461u64;
        let mut next = |n: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695);
            (state >> 33) % n
        };
        // A small alphabet, so that random strings share trigrams.
        let alphabet = ['a', 'b', 'c', 'A', '1', ' ', '-', 'é'];
        for i in 0..5_000 {
            let max = if i % 50 == 0 { 600 } else { 40 };
            let mut word =
                || -> String { (0..next(max)).map(|_| alphabet[next(8) as usize]).collect() };
            let (a, b) = (word(), word());
            check(&a, &b);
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
