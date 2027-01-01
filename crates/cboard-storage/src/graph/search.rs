//! Full-text query builder and ranked search statement (search.md sections 3-4).
//! Everything from the user goes through bound parameters; terms are always quoted FTS5 strings.

use super::{
    read,
    visibility::{node_where, public_visible, visibility_over, EDGE_HEADS, NODES_BY_HEAD},
    GResult, Params,
};
use rusqlite::types::Value as Sql;
use std::collections::HashSet;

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

/// The ranked statement of search.md 4.5 over the visible head nodes that pass `node_filter` (over
/// alias `g`): tier 0 strict, tier 1 any-word (only with fewer than 5 strict rows), ordered by
/// (tier, demoted, score desc, id) with a keyset cursor on `:cursor`. Parameters: `:pid :ctx :inc
/// :text :wq :negs :aq :nq :triq :cursor :cdem :lim` (those that occur).
/// `demoted` is 1 SQL expression over node alias `g`; within a tier, rows where it is 1 sort last.
///
/// Matches are ranked as narrow rows (rowid, id, title similarity, full-text rank); whole nodes,
/// with their provenance and publish mark, are read for the rows of the page only.
pub(crate) fn ranked_page_sql(
    include_documents: bool,
    node_filter: &str,
    fts: &FtsQuery,
    has_cursor: bool,
    demoted: &str,
) -> String {
    let mut ctes = String::new();
    let substring = "instr(lower(g.title||' '||g.body), lower(:text))>0";
    let sub = if fts.tri.is_some() {
        ctes.push_str("s_sub AS MATERIALIZED (SELECT rowid AS row_id FROM graph_nodes_tri WHERE graph_nodes_tri MATCH :triq), ");
        // CASE: the body is lowered only for rows the trigram index matched.
        format!("CASE WHEN g.row_id IN (SELECT row_id FROM s_sub) THEN {substring} ELSE 0 END")
    } else {
        substring.to_owned()
    };
    let sim = "similarity(g.title, :text)";
    let visible = node_where(include_documents);
    let (join, b) = match &fts.strict {
        Strict::Expr(_) => {
            ctes.push_str("s_fts AS MATERIALIZED (SELECT rowid AS row_id, bm25(graph_nodes_fts) AS b FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :wq), ");
            ("LEFT JOIN s_fts f ON f.row_id=g.row_id", "f.b")
        }
        _ => ("", "NULL"),
    };
    let fts_pred = match &fts.strict {
        Strict::Expr(_) => "f.row_id IS NOT NULL",
        Strict::NegationOnly(_) => {
            "g.row_id NOT IN (SELECT rowid FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :negs)"
        }
        Strict::Nothing => "0",
    };
    // The one walk over every head: it keeps matches only.
    ctes.push_str(&format!(
        "strict AS MATERIALIZED (SELECT g.row_id, g.id, {sim} AS sim, {b} AS b
           FROM {NODES_BY_HEAD} JOIN graph_node_types t ON t.type=g.type {join}
           WHERE g.project_id=:pid AND ({node_filter}) {visible} AND ({fts_pred} OR {sim}>=0.3 OR {sub}))"
    ));
    let ranked = |from: &str, tier: u8, rank: &str| {
        format!(
            "SELECT s.row_id, s.id, {tier} AS tier, {demoted} AS demoted, {rank}+s.sim AS score
             FROM {from} s CROSS JOIN graph_nodes g ON g.row_id=s.row_id"
        )
    };
    let mut pool = ranked("strict", 0, "coalesce(-s.b/(1-s.b),0)");
    if fts.any.is_some() {
        ctes.push_str(", l_fts AS MATERIALIZED (SELECT rowid AS row_id, bm25(graph_nodes_fts) AS b FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :aq)");
        let neg = if fts.not.is_some() {
            ctes.push_str(", l_neg AS MATERIALIZED (SELECT rowid AS row_id FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :nq)");
            "AND g.row_id NOT IN (SELECT row_id FROM l_neg)"
        } else {
            ""
        };
        // From the full-text hits to their heads, so its cost follows the hits.
        ctes.push_str(&format!(
            ", loose AS (SELECT g.row_id, g.id, {sim} AS sim, f.b AS b
               FROM l_fts f CROSS JOIN graph_nodes g ON g.row_id=f.row_id
               CROSS JOIN graph_node_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision
               JOIN graph_node_types t ON t.type=g.type
               WHERE (SELECT count(*) FROM (SELECT 1 FROM strict LIMIT 5))<5 {neg} AND g.id NOT IN (SELECT id FROM strict)
                 AND g.project_id=:pid AND ({node_filter}) {visible})"
        ));
        pool.push_str(" UNION ALL ");
        pool.push_str(&ranked("loose", 1, "(-s.b/(1-s.b))"));
    }
    let (cur, cond) = if has_cursor {
        (
            ", cur AS (SELECT tier AS ct, score AS cs, id AS cid FROM pool WHERE id=:cursor)",
            "WHERE EXISTS (SELECT 1 FROM cur WHERE (pool.tier, pool.demoted)>(ct, :cdem) OR (pool.tier=ct AND pool.demoted=:cdem AND (pool.score<cs OR (pool.score=cs AND pool.id>cid))))",
        )
    } else {
        ("", "")
    };
    ctes.push_str(&format!(
        ", pool AS MATERIALIZED ({pool}){cur}, page AS MATERIALIZED (SELECT * FROM pool {cond} ORDER BY tier, demoted, score DESC, id LIMIT :lim), "
    ));
    let base = visibility_over(
        "page CROSS JOIN graph_nodes g ON g.row_id=page.row_id",
        EDGE_HEADS,
        include_documents,
        "0",
        "1",
        &ctes,
        false,
    );
    format!(
        "{base}SELECT n.*, page.demoted AS demoted FROM page CROSS JOIN n ON n.row_id=page.row_id
         ORDER BY page.tier, page.demoted, page.score DESC, page.id"
    )
}

/// The statement [`ranked_page_sql`] replaced (#461), kept as the oracle for the order of results:
/// `base` is the visibility CTEs, `demoted` an expression over row alias `s`.
#[cfg(test)]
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

/// One hit of [`read::Reader::search_text`].
pub struct TextHit {
    pub id: String,
    pub ty: String,
    pub title: String,
    pub body: String,
}

/// Matches of a common word ranked at first; see [`read::Reader::search_text`].
const CANDIDATES: i64 = 2000;

/// The expressions for text typed into a search box: no quotes or leading `-` operators.
fn build_literal(text: &str) -> FtsQuery {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == '"')
        .map(|w| w.trim_start_matches('-'))
        .collect();
    let mut fts = FtsQuery {
        tri: build(text).tri,
        ..build(&words.join(" "))
    };
    // Too short for the trigram index: match the start of a word instead of reading every body.
    if text.chars().count() < 3 {
        let words = subwords(text);
        fts.strict = match words.is_empty() {
            true => Strict::Nothing,
            false => Strict::Expr(format!("{}*", quoted(&words))),
        };
        fts.any = None;
    }
    fts
}

/// The statement of [`read::Reader::search_text`]: rows matched by the FTS expression or, when
/// `substring` is set, by the text itself; rows that hold the text in their title first. At most
/// `:cap` rows of each index are ranked, so matches in this project's current titles come from a
/// set of their own: they go first however common the word is.
fn text_sql(substring: bool) -> String {
    let (more, matched) = if substring {
        (
            "UNION SELECT row_id FROM (SELECT rowid AS row_id FROM graph_nodes_tri WHERE graph_nodes_tri MATCH :triq ORDER BY rowid DESC LIMIT :cap)",
            "(f.row_id IS NOT NULL OR n.row_id IS NOT NULL OR instr(lower(g.title||' '||g.body), lower(:text))>0)",
        )
    } else {
        ("", "1")
    };
    format!(
        "WITH f AS MATERIALIZED (SELECT rowid AS row_id, bm25(graph_nodes_fts) AS b FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :wq ORDER BY rank LIMIT :cap),
         n AS MATERIALIZED (SELECT g.row_id, bm25(graph_nodes_fts) AS b FROM graph_nodes_fts
             CROSS JOIN graph_nodes g ON g.row_id=graph_nodes_fts.rowid
             CROSS JOIN graph_node_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision
             WHERE graph_nodes_fts MATCH :nq AND g.project_id=:pid
             ORDER BY instr(lower(g.title), lower(:text))>0 DESC, b LIMIT :cap),
         c AS (SELECT row_id FROM f UNION SELECT row_id FROM n {more})
         SELECT g.id, g.type, g.title, g.body FROM c
         CROSS JOIN graph_nodes g ON g.row_id=c.row_id
         CROSS JOIN graph_node_heads h ON h.project_id=g.project_id AND h.id=g.id AND h.revision=g.revision
         JOIN graph_node_types t ON t.type=g.type
         LEFT JOIN f ON f.row_id=g.row_id
         LEFT JOIN n ON n.row_id=g.row_id
         WHERE g.project_id=:pid AND t.layer NOT IN ('project_context','documents') AND g.lifecycle='active'
           AND (:ctx OR {visible}) AND {matched}
         ORDER BY {demoted}, instr(lower(g.title), lower(:text))>0 DESC, coalesce(f.b,n.b,0), g.id
         LIMIT :lim",
        visible = public_visible("g", "t"),
        demoted = read::demoted("g", true),
    )
}

impl read::Reader<'_> {
    /// Search for literal `text` over current nodes, without code and document pages: the words,
    /// substring and any-word tiers of the ranked query, without its fuzzy title match, which
    /// reads every title. A common word ranks its best [`CANDIDATES`] matches, and all of them only
    /// when those do not fill `limit`.
    pub fn search_text(&self, text: &str, limit: i64) -> GResult<Vec<TextHit>> {
        let fts = build_literal(text);
        let opt = |v: Option<&str>| v.map_or(Sql::Null, |v| Sql::Text(v.to_owned()));
        let strict = match &fts.strict {
            Strict::Expr(e) => Some(e.as_str()),
            _ => None,
        };
        self.read(false, |s| {
            let run = |wq: Option<&str>, tri: Option<&str>| {
                let sql = text_sql(tri.is_some());
                // An empty phrase matches nothing.
                let words = wq.unwrap_or("\"\"");
                let title = format!("{{title}} : ({words})");
                let mut hits = Vec::new();
                // A negative LIMIT is no limit.
                for cap in [CANDIDATES, -1] {
                    let params: Params = vec![
                        (":text", opt(Some(text))),
                        (":wq", opt(Some(words))),
                        (":nq", opt(Some(&title))),
                        (":triq", opt(tri)),
                        (":cap", Sql::Integer(cap)),
                        (":lim", Sql::Integer(limit)),
                    ];
                    hits = s.rows(&sql, params, |r| {
                        Ok(TextHit {
                            id: r.get(0)?,
                            ty: r.get(1)?,
                            title: r.get(2)?,
                            body: r.get(3)?,
                        })
                    })?;
                    if hits.len() as i64 >= limit {
                        break;
                    }
                }
                Ok::<_, super::GraphError>(hits)
            };
            let mut hits = run(strict, fts.tri.as_deref())?;
            // Few matches: add nodes that hold any one of the words.
            if let (true, Some(any)) = (hits.len() < 5, fts.any.as_deref()) {
                let seen: HashSet<String> = hits.iter().map(|h| h.id.clone()).collect();
                hits.extend(
                    run(Some(any), None)?
                        .into_iter()
                        .filter(|h| !seen.contains(&h.id)),
                );
                hits.truncate(limit as usize);
            }
            Ok(hits)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_seed::{seed_id, seed_rows, Rng, SeedRow};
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

    /// The ids a ranked statement returns, with their demoted flag, in order.
    fn ids(conn: &rusqlite::Connection, sql: &str, params: &[(&str, Sql)]) -> Vec<(String, i64)> {
        let mut stmt = conn.prepare(sql).unwrap();
        for (name, value) in params {
            if let Some(i) = stmt.parameter_index(name).unwrap() {
                stmt.raw_bind_parameter(i, value).unwrap();
            }
        }
        let mut rows = stmt.raw_query();
        let mut out = Vec::new();
        while let Some(r) = rows.next().unwrap() {
            out.push((r.get("id").unwrap(), r.get("demoted").unwrap()));
        }
        out
    }

    /// 400 nodes over a small vocabulary: ties, demoted and withdrawn rows, repo provenance, publish
    /// marks, old revisions, and 0 to 6 nodes with the words `limit0` to `limit6`.
    fn seeded(db: &crate::Db, pid: &str) {
        const WORDS: &[&str] = &[
            "heron", "otter", "cursor", "graph", "ledger", "binder", "walrus", "signal", "harbor",
            "meadow", "quartz", "tunnel",
        ];
        let mut rng = Rng::new(5);
        let mut rows: Vec<SeedRow> = (0..400)
            .map(|i| {
                let mut words = |n: usize| {
                    (0..n)
                        .map(|_| rng.pick(WORDS))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                SeedRow {
                    id: seed_id(9, i),
                    ty: ["claim", "question", "symbol"][i % 3].into(),
                    title: words(3),
                    aliases: vec![],
                    lifecycle: if i % 17 == 0 { "withdrawn" } else { "active" }.into(),
                    body: words(12),
                    properties: (i % 11 == 0)
                        .then(|| r#"{"expiresAt":"2001-01-01T00:00:00Z"}"#.into()),
                    namespace: None,
                }
            })
            .collect();
        rows[1].title = "Pelican migration ledger".into();
        rows[2].title = "xq".into();
        rows[4].body = "the and of".into();
        for n in 0..=6 {
            for row in &mut rows[40 * n + 20..41 * n + 20] {
                row.body.push_str(&format!(" limit{n}"));
            }
        }
        db.write(|conn| {
            conn.execute(
                "INSERT INTO projects(id,title,visibility,owner_id) VALUES(?1,'P','private','u')",
                [pid],
            )?;
            seed_rows(conn, pid, "u", &rows)?;
            for (i, r) in rows.iter().enumerate() {
                if i % 2 == 0 || i == 1 {
                    conn.execute(
                        "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) VALUES(?1,?2,'human','u',1)",
                        [pid, &r.id],
                    )?;
                }
                if i % 5 == 0 {
                    conn.execute(
                        "INSERT INTO graph_node_provenance(project_id,id,revision,ordinal,locator) VALUES(?1,?2,1,0,'{\"kind\":\"repo\"}')",
                        [pid, &r.id],
                    )?;
                }
                if i % 7 == 0 {
                    // Revision 1 stays in both full-text indexes; only revision 2 may be found.
                    conn.execute(
                        "INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,status,namespace,client_key,properties,derivation,lifecycle,reason,merged_into,created_by,contribution_id,graph_revision)
                         SELECT project_id,id,2,type,'gull '||title,replace(body,'heron','gull'),aliases,status,namespace,client_key,properties,derivation,lifecycle,reason,merged_into,created_by,contribution_id,graph_revision
                         FROM graph_nodes WHERE project_id=?1 AND id=?2",
                        [pid, &r.id],
                    )?;
                    conn.execute(
                        "UPDATE graph_node_heads SET revision=2 WHERE project_id=?1 AND id=?2",
                        [pid, &r.id],
                    )?;
                }
            }
            Ok::<_, crate::DbError>(())
        })
        .unwrap();
    }

    /// Of the queries, those of one group (see `shared_out`).
    fn same_ranked_ids((group, groups): (usize, usize)) {
        let db = crate::Db::open_in_memory().unwrap();
        crate::migrate::migrate(&db).unwrap();
        let pid = "11111111-1111-7111-8111-111111111111";
        seeded(&db, pid);
        seeded(&db, "22222222-2222-7222-8222-222222222222");
        let conn = db.writer();
        let text = |t: &str| Sql::Text(t.to_owned());
        let opt = |t: Option<&str>| t.map_or(Sql::Null, text);
        let mut found = 0;
        for query in [
            "heron",
            "otter ledger",
            "\"graph cursor\"",
            "walrus -signal",
            "-harbor",
            "Pelicen migraton ledger",
            "pelican quartz",
            "xq",
            "the and of",
            "ledg",
            "heron or tunnel",
            "zzzyyyxxx",
            "gull",
            "limit0 heron",
            "limit1 heron",
            "limit4 heron",
            "limit5 heron",
            "limit6 heron",
            "limit4",
            "limit5",
            "limit4 -walrus",
        ]
        .into_iter()
        .skip(group)
        .step_by(groups)
        {
            let fts = build(query);
            let (wq, negs) = match &fts.strict {
                Strict::Expr(e) => (Some(e.as_str()), None),
                Strict::NegationOnly(e) => (None, Some(e.as_str())),
                Strict::Nothing => (None, None),
            };
            for (ctx, inc, docs, filter) in [
                (true, false, false, "1"),
                (true, true, false, "1"),
                (false, false, false, "1"),
                (true, false, true, "1"),
                (false, true, true, "1"),
                (true, false, false, "g.type='claim'"),
            ] {
                let mut params = vec![
                    (":pid", text(pid)),
                    (":ctx", Sql::Integer(ctx.into())),
                    (":inc", Sql::Integer(inc.into())),
                    (":text", text(query)),
                    (":wq", opt(wq)),
                    (":negs", opt(negs)),
                    (":aq", opt(fts.any.as_deref())),
                    (":nq", opt(fts.not.as_deref())),
                    (":triq", opt(fts.tri.as_deref())),
                    (":cursor", Sql::Null),
                    (":cdem", Sql::Integer(0)),
                    (":lim", Sql::Integer(1000)),
                ];
                let base = visibility_over(NODES_BY_HEAD, EDGE_HEADS, docs, "1", filter, "", false);
                let run = |cursor: bool, params: &[(&str, Sql)]| {
                    let old = ranked_sql(&base, &fts, cursor, &read::demoted("s", true));
                    let demoted = read::demoted("g", true);
                    let new = ranked_page_sql(docs, filter, &fts, cursor, &demoted);
                    let (old, new) = (ids(&conn, &old, params), ids(&conn, &new, params));
                    assert_eq!(
                        old, new,
                        "{query:?} ctx={ctx} inc={inc} docs={docs} {filter} cursor={cursor}"
                    );
                    new
                };
                let all = run(false, &params);
                found += all.len();
                // Pages of 7 after a cursor, from the start, the middle and the end of the list.
                params.retain(|(n, _)| ![":cursor", ":cdem", ":lim"].contains(n));
                params.push((":lim", Sql::Integer(7)));
                for at in [0, all.len() / 2, all.len().saturating_sub(1)] {
                    let Some((id, demoted)) = all.get(at) else {
                        continue;
                    };
                    let mut p = params.clone();
                    p.push((":cursor", text(id)));
                    p.push((":cdem", Sql::Integer(*demoted)));
                    let page = run(true, &p);
                    assert!(
                        page.iter().eq(all.iter().skip(at + 1).take(7)),
                        "{query:?} after {at}"
                    );
                }
            }
        }
        assert!(found > 500, "the queries must match: {found}");
    }

    mod ranked_statement_returns_the_ids_and_order_of_the_one_it_replaced {
        shared_out!(super::same_ranked_ids; a b c);
    }
}
