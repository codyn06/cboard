//! Full-text query builder and ranked search statement (search.md sections 3-4).
//! Everything from the user goes through bound parameters; terms are always quoted FTS5 strings.

const STOPWORDS: &[&str] = &[
    "i",
    "me",
    "my",
    "myself",
    "we",
    "our",
    "ours",
    "ourselves",
    "you",
    "your",
    "yours",
    "yourself",
    "yourselves",
    "he",
    "him",
    "his",
    "himself",
    "she",
    "her",
    "hers",
    "herself",
    "it",
    "its",
    "itself",
    "they",
    "them",
    "their",
    "theirs",
    "themselves",
    "what",
    "which",
    "who",
    "whom",
    "this",
    "that",
    "these",
    "those",
    "am",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "have",
    "has",
    "had",
    "having",
    "do",
    "does",
    "did",
    "doing",
    "a",
    "an",
    "the",
    "and",
    "but",
    "if",
    "or",
    "because",
    "as",
    "until",
    "while",
    "of",
    "at",
    "by",
    "for",
    "with",
    "about",
    "against",
    "between",
    "into",
    "through",
    "during",
    "before",
    "after",
    "above",
    "below",
    "to",
    "from",
    "up",
    "down",
    "in",
    "out",
    "on",
    "off",
    "over",
    "under",
    "again",
    "further",
    "then",
    "once",
    "here",
    "there",
    "when",
    "where",
    "why",
    "how",
    "all",
    "any",
    "both",
    "each",
    "few",
    "more",
    "most",
    "other",
    "some",
    "such",
    "no",
    "nor",
    "not",
    "only",
    "own",
    "same",
    "so",
    "than",
    "too",
    "very",
    "s",
    "t",
    "can",
    "will",
    "just",
    "don",
    "should",
    "now",
];

fn is_stop(w: &str) -> bool {
    STOPWORDS.contains(&w)
}

/// Maximal runs of Unicode letters/numbers, lower-cased (the unicode61 token rule).
fn subwords(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn quoted(words: &[String]) -> String {
    format!("\"{}\"", words.join(" ").replace('"', "\"\""))
}

/// How the strict tier uses the FTS index.
#[derive(Debug, PartialEq, Eq)]
pub enum Strict {
    /// `wq`: match this expression.
    Expr(String),
    /// Only negated terms: every row except those matching this OR expression.
    NegationOnly(String),
    /// Nothing is left of the query: the FTS branch matches no row.
    Nothing,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FtsQuery {
    pub strict: Strict,
    /// Any-word expression of the loose tier.
    pub any: Option<String>,
    /// Negated words excluded from the loose tier.
    pub not: Option<String>,
    /// Trigram phrase for the substring accelerator (queries of 3+ characters).
    pub tri: Option<String>,
}

/// One item of a websearch query: negated flag and its FTS term (None when it vanishes).
fn items(q: &str) -> Vec<Vec<(bool, String)>> {
    let c: Vec<char> = q.chars().collect();
    let mut groups: Vec<Vec<(bool, String)>> = vec![Vec::new()];
    let mut i = 0;
    while i < c.len() {
        if c[i].is_whitespace() {
            i += 1;
            continue;
        }
        let mut neg = false;
        if c[i] == '-' && c.get(i + 1).is_some_and(|n| !n.is_whitespace()) {
            neg = true;
            i += 1;
        }
        let (text, phrase) = if c[i] == '"' {
            let start = i + 1;
            let end = c[start..]
                .iter()
                .position(|x| *x == '"')
                .map_or(c.len(), |p| start + p);
            i = (end + 1).min(c.len());
            (c[start..end].iter().collect::<String>(), true)
        } else {
            let start = i;
            while i < c.len() && !c[i].is_whitespace() && c[i] != '"' {
                i += 1;
            }
            if i == start {
                i += 1; // lone '-' before a quote etc.: nothing to read
                continue;
            }
            (c[start..i].iter().collect::<String>(), false)
        };
        if !phrase && !neg && text.eq_ignore_ascii_case("or") {
            groups.push(Vec::new());
            continue;
        }
        let subs = subwords(&text);
        let term = match subs.len() {
            0 => None,
            1 if !phrase && is_stop(&subs[0]) => None,
            _ if subs.iter().all(|w| is_stop(w)) => None,
            _ => Some(quoted(&subs)),
        };
        if let (Some(t), Some(g)) = (term, groups.last_mut()) {
            g.push((neg, t));
        }
    }
    groups
}

/// `looseQuery` of read.ts: words of positive and of negated terms, stopwords removed.
fn loose(q: &str) -> (Option<String>, Option<String>) {
    let c: Vec<char> = q.chars().collect();
    let (mut pos, mut neg): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let words = |t: &str| -> Vec<String> {
        subwords(t)
            .into_iter()
            .filter(|w| w != "or" && w != "and" && !is_stop(w))
            .collect()
    };
    let mut i = 0;
    while i < c.len() {
        if c[i].is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        let qpos = if c[i] == '"' {
            Some(i)
        } else if c[i] == '-' && c.get(i + 1) == Some(&'"') {
            Some(i + 1)
        } else {
            None
        };
        if let Some(qp) = qpos {
            i = c[qp + 1..]
                .iter()
                .position(|x| *x == '"')
                .map_or(c.len(), |p| qp + 1 + p + 1);
        } else {
            while i < c.len() && !c[i].is_whitespace() {
                i += 1;
            }
        }
        let term: String = c[start..i].iter().collect();
        if term.starts_with('-') && term.chars().count() > 1 {
            neg.extend(words(&term[1..]));
        } else {
            pos.extend(words(&term));
        }
    }
    let join = |w: Vec<String>| {
        (!w.is_empty()).then(|| {
            w.iter()
                .map(|x| quoted(std::slice::from_ref(x)))
                .collect::<Vec<_>>()
                .join(" OR ")
        })
    };
    (join(pos), join(neg))
}

pub fn build(q: &str) -> FtsQuery {
    let groups = items(q);
    let mut exprs = Vec::new();
    let mut negs = Vec::new();
    for g in &groups {
        let pos: Vec<&str> = g
            .iter()
            .filter(|(n, _)| !n)
            .map(|(_, t)| t.as_str())
            .collect();
        negs.extend(g.iter().filter(|(n, _)| *n).map(|(_, t)| t.clone()));
        if pos.is_empty() {
            continue;
        }
        let mut e = pos.join(" AND ");
        for (_, t) in g.iter().filter(|(n, _)| *n) {
            e.push_str(" NOT ");
            e.push_str(t);
        }
        exprs.push(e);
    }
    let strict = if !exprs.is_empty() {
        Strict::Expr(exprs.join(" OR "))
    } else if !negs.is_empty() {
        Strict::NegationOnly(negs.join(" OR "))
    } else {
        Strict::Nothing
    };
    let (any, not) = loose(q);
    FtsQuery {
        strict,
        any,
        not,
        tri: (q.chars().count() >= 3).then(|| format!("\"{}\"", q.replace('"', "\"\""))),
    }
}

/// The strict-match predicate over columns `row_id`, `title`, `body` (parameters `:text`, `:wq`/`:negs`).
pub(crate) fn strict_match(fts: &FtsQuery) -> String {
    let fts_part = match &fts.strict {
        Strict::Expr(_) => {
            "row_id IN (SELECT rowid FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :wq)"
        }
        Strict::NegationOnly(_) => {
            "row_id NOT IN (SELECT rowid FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :negs)"
        }
        Strict::Nothing => "0",
    };
    format!(
        "({fts_part} OR similarity(lower(title), lower(:text))>=0.3 OR instr(lower(title||' '||body), lower(:text))>0)"
    )
}

/// The ranked statement of search.md 4.5 over the visibility CTEs `base` (which ends in a space):
/// tier 0 strict, tier 1 any-word (only with fewer than 5 strict rows), ordered by
/// (tier, demoted, score desc, id) with a keyset cursor on `:cursor`. Parameters: `:text :wq :negs :aq :nq
/// :triq :cursor :lim` (those that occur).
/// `demoted` is 1 SQL expression over row alias `s`; within a tier, rows where it is 1 sort last.
pub(crate) fn ranked_sql(base: &str, fts: &FtsQuery, has_cursor: bool, demoted: &str) -> String {
    let mut ctes = String::new();
    let (join, b) = match &fts.strict {
        Strict::Expr(_) => {
            ctes.push_str(", s_fts AS MATERIALIZED (SELECT rowid AS row_id, bm25(graph_nodes_fts) AS b FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :wq)");
            ("LEFT JOIN s_fts f ON f.row_id=n.row_id", "f.b")
        }
        _ => ("", "NULL"),
    };
    let fts_pred = match &fts.strict {
        Strict::Expr(_) => "f.row_id IS NOT NULL",
        Strict::NegationOnly(_) => {
            "n.row_id NOT IN (SELECT rowid FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :negs)"
        }
        Strict::Nothing => "0",
    };
    let substring = "instr(lower(n.title||' '||n.body), lower(:text))>0";
    let sub_pred = if fts.tri.is_some() {
        ctes.push_str(", s_sub AS MATERIALIZED (SELECT rowid AS row_id FROM graph_nodes_tri WHERE graph_nodes_tri MATCH :triq)");
        format!("(n.row_id IN (SELECT row_id FROM s_sub) AND {substring})")
    } else {
        substring.to_owned()
    };
    ctes.push_str(&format!(
        ", strict AS (SELECT n.*, {b} AS b FROM n {join} WHERE {fts_pred} OR similarity(lower(n.title), lower(:text))>=0.3 OR {sub_pred})"
    ));
    let score = |t: &str, first: bool| {
        let r = if first {
            format!("coalesce(-{t}.b/(1-{t}.b),0)")
        } else {
            format!("(-{t}.b/(1-{t}.b))")
        };
        format!("{r}+similarity(lower({t}.title), lower(:text))")
    };
    let pool = if fts.any.is_some() {
        ctes.push_str(", l_fts AS MATERIALIZED (SELECT rowid AS row_id, bm25(graph_nodes_fts) AS b FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :aq)");
        let neg = if fts.not.is_some() {
            ctes.push_str(", l_neg AS MATERIALIZED (SELECT rowid AS row_id FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :nq)");
            "AND n.row_id NOT IN (SELECT row_id FROM l_neg)"
        } else {
            ""
        };
        ctes.push_str(&format!(
            ", loose AS (SELECT n.*, f.b AS b FROM n JOIN l_fts f ON f.row_id=n.row_id
               WHERE (SELECT count(*) FROM (SELECT 1 FROM strict LIMIT 5))<5 {neg} AND n.id NOT IN (SELECT id FROM strict))"
        ));
        format!(
            "SELECT s.*, 0 AS tier, {demoted} AS demoted, {} AS score FROM strict s
             UNION ALL SELECT s.*, 1, {demoted}, {} FROM loose s",
            score("s", true),
            score("s", false)
        )
    } else {
        format!(
            "SELECT s.*, 0 AS tier, {demoted} AS demoted, {} AS score FROM strict s",
            score("s", true)
        )
    };
    let (cur, cond) = if has_cursor {
        (
            ", cur AS (SELECT tier AS ct, score AS cs, id AS cid FROM pool WHERE id=:cursor)",
            "WHERE EXISTS (SELECT 1 FROM cur WHERE (pool.tier, pool.demoted)>(ct, :cdem) OR (pool.tier=ct AND pool.demoted=:cdem AND (pool.score<cs OR (pool.score=cs AND pool.id>cid))))",
        )
    } else {
        ("", "")
    };
    format!(
        "{base}{ctes}, pool AS ({pool}){cur} SELECT * FROM pool {cond} ORDER BY tier, demoted, score DESC, id LIMIT :lim"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strict(q: &str) -> (String, Option<String>, Option<String>) {
        let f = build(q);
        let s = match f.strict {
            Strict::Expr(e) => e,
            Strict::NegationOnly(n) => format!("NEG:{n}"),
            Strict::Nothing => "NOTHING".into(),
        };
        (s, f.any, f.not)
    }

    #[test]
    fn worked_examples_of_search_md() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(
            strict("graph contribution"),
            (
                "\"graph\" AND \"contribution\"".into(),
                some("\"graph\" OR \"contribution\""),
                None
            )
        );
        assert_eq!(
            strict("the login page"),
            (
                "\"login\" AND \"page\"".into(),
                some("\"login\" OR \"page\""),
                None
            )
        );
        assert_eq!(
            strict("\"fix the bug\" or crash"),
            (
                "\"fix the bug\" OR \"crash\"".into(),
                some("\"fix\" OR \"bug\" OR \"crash\""),
                None
            )
        );
        assert_eq!(
            strict("signal -\"segmentation fault\""),
            (
                "\"signal\" NOT \"segmentation fault\"".into(),
                some("\"signal\""),
                some("\"segmentation\" OR \"fault\"")
            )
        );
        assert_eq!(
            strict("-draft"),
            ("NEG:\"draft\"".into(), None, some("\"draft\""))
        );
        assert_eq!(strict("the and or"), ("NOTHING".into(), None, None));
        assert_eq!(
            strict("pg_trgm"),
            ("\"pg trgm\"".into(), some("\"pg\" OR \"trgm\""), None)
        );
        assert_eq!(
            strict("NEAR(a b) title:x*"),
            (
                "\"near a\" AND \"b\" AND \"title x\"".into(),
                some("\"near\" OR \"b\" OR \"title\" OR \"x\""),
                None
            )
        );
    }

    #[test]
    fn trigram_phrase_needs_three_characters() {
        assert_eq!(build("ab").tri, None);
        assert_eq!(build("a\"bc").tri, Some("\"a\"\"bc\"".into()));
    }

    #[test]
    fn operators_never_reach_fts5() {
        let f = build("a OR b AND NOT c) \" * ^");
        if let Strict::Expr(e) = f.strict {
            assert!(
                e.chars()
                    .all(|c| c != '*' && c != '^' && c != ')' && c != '('),
                "{e}"
            );
        }
    }
}
