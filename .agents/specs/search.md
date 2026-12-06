# Search and similarity design (ticket 1b)

Replaces the Postgres `search tsvector` + `websearch_to_tsquery('english', ...)` + `ts_rank` + pg_trgm (`similarity`, `%`) used by `packages/graph/src/read.ts:240-300` (ranked `query_graph`) and `contributions.ts:72, 384` (duplicate detection).
Parity target (spec 3, 8.2 items 12-14): the same rows match (id sets) wherever the Postgres semantics can be reproduced exactly; ranking order is best-effort and never asserted byte-for-byte, except the tier rule and keyset paging, which are exact. `similarity()` is exact (all 62 pg pairs, 1a fixture).
Everything here is checked by `node .agents/specs/tools/check-schema.js` (sections 4-7 of that script).

## 1. Where search runs
| Caller | Text predicate | Section |
|---|---|---|
| `query_graph` / `GET .../query` with `text`, depth 0 (ranked) | strict tier OR loose tier, scored, keyset cursor | 4 |
| `query_graph` with `text` and depth > 0 (traversal seeds), and the plain listing branch with text | the strict-match predicate only, `ORDER BY id` | 4.1 |
| `submit_contribution` duplicate / conflict detection | `norm_title` equality + `similarity >= 0.88` | 5.4 |

## 2. Index tables (schema.sql)
- `graph_nodes_fts(title, body)`: FTS5, `tokenize='porter unicode61 remove_diacritics 0'`, external content `graph_nodes`, `content_rowid='row_id'`. Porter stems like the Postgres `english` snowball stemmer for the common cases; `remove_diacritics 0` because `english` does not unaccent (`café` stays `café`).
- `graph_nodes_tri(doc)`: FTS5 `tokenize='trigram'` (case-insensitive), contentless with `contentless_delete=1`, `doc = title || ' ' || body` (the exact string Postgres searched with `strpos`).
- Sync: `graph_nodes_fts_insert` (AFTER INSERT) writes both; `graph_nodes_fts_delete` (AFTER DELETE, project deletion only) removes both. Rows are immutable, so there is no UPDATE trigger.
- `graph_nodes.row_id INTEGER PRIMARY KEY` is the FTS rowid. An explicit INTEGER PRIMARY KEY keeps rowids stable across VACUUM (an implicit rowid may be renumbered, which would silently corrupt an external-content index). This refines spec 8.2 item 12 ("implicit integer rowid"); the composite key stays as UNIQUE and FK target.
- Heads only: every search joins the visibility CTE `n`, which is built from `graph_node_heads` (old revisions are in the FTS index but never match). `MATCH` subqueries return rowids of all projects; the join with `n` (one project) restricts them.

## 3. Query builder (websearch_to_tsquery subset)
Input: `q` (1..1000 chars, read.ts:236). Output: `wq` (strict FTS5 expression), `aq` / `nq` (loose any-word and negated-word expressions), `triq` (trigram phrase), all bound as parameters; nothing from `q` is ever spliced into SQL text.

### 3.1 Grammar (Postgres websearch semantics kept)
```
query  := group ( "or" group )*          -- the bare word "or" (any case) separates groups; leading/trailing/repeated "or" ignored
group  := item+                           -- items in a group are ANDed
item   := ["-"] ( phrase | word )         -- "-" directly before an item negates it
phrase := '"' any-chars ( '"' | end )     -- an unclosed quote runs to the end of the input
word   := run of non-space characters
```
All other punctuation is a separator. `and` is not an operator (Postgres drops it as a stopword).

### 3.2 Terms
1. Split each word or phrase into sub-words: maximal runs of Unicode letters/numbers (the unicode61 token rule); lowercase (Unicode).
2. Drop stopwords (3.4) from words. A word made only of stopwords disappears. For a phrase, keep every sub-word inside the FTS5 phrase (FTS5 indexes stopwords, so the phrase matches the same adjacent text); a phrase made only of stopwords disappears.
3. A word that splits into several sub-words (`foo-bar`, `v1.2`) becomes an FTS5 phrase of them (Postgres keeps such compounds adjacent); like a quoted phrase it keeps its stopwords and disappears only when every sub-word is a stopword.
4. Each term is emitted as an FTS5 string: `"w"` or `"w1 w2"` (sub-words contain no `"`; the builder still doubles `"` defensively). Quoting disables every FTS5 operator, column filter, prefix `*` and `NEAR` that a user could type.

### 3.3 Expression
- Group: positive terms joined with ` AND `, then ` NOT <term>` for each negated term (FTS5 `NOT` is binary and binds tighter than `AND`, so `a NOT b AND c` = `(a NOT b) AND c`, the Postgres `a & !b & c`).
- Query: groups joined with ` OR ` (FTS5 precedence NOT > AND > OR equals tsquery `! > & > |`).
- A group with no positive term is dropped from `wq`. If every group is dropped and negated terms exist ("negation-only", e.g. `-draft`), the strict FTS branch becomes `n.row_id NOT IN (SELECT rowid FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :negs)` with `:negs` = the negated terms joined with ` OR `. If nothing remains at all, the FTS branch matches nothing (Postgres: empty tsquery matches nothing); the similarity and substring branches still apply.
- Loose tier (`looseQuery`, read.ts:61, ported literally): terms are `-?"[^"]*"?|\S+`; words are split on non letter/number; `or`/`and` dropped; positive words -> `aq` = `"w1" OR "w2" ...`, negated words -> `nq` the same way; stopwords dropped from both (Postgres dropped them inside `websearch_to_tsquery`). Either is NULL when empty.
- `triq` = `"` + q with `"` doubled + `"` (only when q has >= 3 characters).

### 3.4 Stopwords (Postgres `english.stop`, 127 words, PostgreSQL 17 `share/tsearch_data/english.stop`)
```
i me my myself we our ours ourselves you your yours yourself yourselves he him his himself she her hers herself it its itself
they them their theirs themselves what which who whom this that these those am is are was were be been being have has had having
do does did doing a an the and but if or because as until while of at by for with about against between into through during before
after above below to from up down in out on off over under again further then once here there when where why how all any both each
few more most other some such no nor not only own same so than too very s t can will just don should now
```
Compared after lowercasing, before stemming (as the Postgres dictionary).

### 3.5 Worked examples
| q | wq | aq | nq |
|---|---|---|---|
| `graph contribution` | `"graph" AND "contribution"` | `"graph" OR "contribution"` | NULL |
| `the login page` | `"login" AND "page"` | `"login" OR "page"` | NULL |
| `"fix the bug" or crash` | `"fix the bug" OR "crash"` | `"fix" OR "bug" OR "crash"` | NULL |
| `signal -"segmentation fault"` | `"signal" NOT "segmentation fault"` | `"signal"` | `"segmentation" OR "fault"` |
| `-draft` | negation-only: `NOT IN (MATCH "draft")` | NULL | `"draft"` |
| `the and or` | (nothing: FTS branch empty) | NULL | NULL |
| `pg_trgm` | `"pg trgm"` | `"pg" OR "trgm"` | NULL |
| `NEAR(a b) title:x*` | `"near a" AND "b" AND "title x"` (operators become plain words; the stopword `a` stays inside the compound `NEAR(a`) | `"near" OR "b" OR "title" OR "x"` | NULL |
Porter stems query strings itself (`"migrating"` matches `migrate`; checked in `check-schema.js`).

## 4. Tiers, scoring, paging (read.ts:254-300)

### 4.1 Strict match (tier 0), also used unranked for traversal seeds and the plain listing with text
A visible head row matches when any of:
1. FTS: `n.row_id IN (SELECT rowid FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :wq)` (or the negation-only form);
2. Similarity: `similarity(lower(n.title), lower(:q)) >= 0.3` (pg_trgm `%` with the default `pg_trgm.similarity_threshold` 0.3);
3. Substring (runs for every query, spec 8.2 item 13): `instr(lower(n.title || ' ' || n.body), lower(:q)) > 0`; when q has >= 3 characters it is accelerated as `n.row_id IN (SELECT rowid FROM graph_nodes_tri WHERE graph_nodes_tri MATCH :triq) AND instr(...) > 0` (the trigram match is a superset: it folds Unicode case, while SQLite and C-locale Postgres `lower()` fold ASCII only; the `instr` recheck makes it exact). Below 3 characters the trigram table cannot match, so the plain `instr` scan over `n` is the short-query fallback.

### 4.2 Loose tier (tier 1)
Only when the strict set has fewer than 5 rows (`(SELECT count(*) FROM (SELECT 1 FROM strict LIMIT 5)) < 5`): rows matching `aq`, not matching `nq`, not already strict, and passing the same filters.

### 4.3 Score
Postgres: `ts_rank(search, wq|aq) + similarity(lower(title), lower(q))`. Port: `score = r / (1 + r) + similarity(lower(title), lower(q))` with `r = -bm25(graph_nodes_fts)` from the tier's own MATCH (`wq` for tier 0, `aq` for tier 1), `r = 0` for a strict row that matched only by similarity or substring. `r/(1+r)` maps bm25 (unbounded) into [0,1) like ts_rank, so similarity keeps its weight. bm25 uses equal column weights (to_tsvector had none) and corpus statistics of the whole file (ts_rank used none): order differs from Postgres, by design not asserted.
Order: `tier ASC, score DESC, id ASC`.

### 4.4 Keyset cursor (no loops, no skips)
The cursor stays a node id (`nextCursor` = last returned id, as Node). Each page runs one statement: `pool` (all tier rows with scores) and `cur` = the cursor row's `(tier, score, id)` looked up in the same `pool`; rows after it satisfy `tier > ct OR (tier = ct AND (score < cs OR (score = cs AND id > cid)))`. A cursor not in the pool ends the listing (empty page), as Node. Because the cursor's score is recomputed in the same statement as every other score, the comparison is exact even though bm25 depends on data; with unchanged data two statements produce identical scores (deterministic functions, same SQLite build). Ticket 2b adds a test that pages a 300-row result with limit 7 and asserts the concatenation equals the unpaged order (no duplicates, no gaps).

### 4.5 Statement shape (Rust builds it; parameters only)
```sql
WITH n AS MATERIALIZED ( <visibility CTE over heads + type/layer/status/derivation/client_key/namespace/node filters> ),
 s_fts AS (SELECT rowid AS row_id, bm25(graph_nodes_fts) AS b FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :wq),
 s_sub AS (SELECT rowid AS row_id FROM graph_nodes_tri WHERE graph_nodes_tri MATCH :triq),          -- q >= 3 chars only
 strict AS (SELECT n.*, f.b FROM n LEFT JOIN s_fts f ON f.row_id = n.row_id
            WHERE f.row_id IS NOT NULL OR similarity(lower(n.title), lower(:q)) >= 0.3
               OR (n.row_id IN (SELECT row_id FROM s_sub) AND instr(lower(n.title || ' ' || n.body), lower(:q)) > 0)),
 l_fts AS (SELECT rowid AS row_id, bm25(graph_nodes_fts) AS b FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :aq),
 l_neg AS (SELECT rowid AS row_id FROM graph_nodes_fts WHERE graph_nodes_fts MATCH :nq),
 loose AS (SELECT n.*, f.b FROM n JOIN l_fts f ON f.row_id = n.row_id
           WHERE (SELECT count(*) FROM (SELECT 1 FROM strict LIMIT 5)) < 5
             AND n.row_id NOT IN (SELECT row_id FROM l_neg) AND n.id NOT IN (SELECT id FROM strict)),
 pool AS (SELECT s.*, 0 AS tier, coalesce(-s.b / (1 - s.b), 0) + similarity(lower(s.title), lower(:q)) AS score FROM strict s
          UNION ALL
          SELECT l.*, 1, -l.b / (1 - l.b) + similarity(lower(l.title), lower(:q)) FROM loose l),
 cur AS (SELECT tier AS ct, score AS cs, id AS cid FROM pool WHERE id = :cursor)
SELECT <NODE_COLUMNS>, tier, score FROM pool
WHERE :cursor IS NULL OR EXISTS (SELECT 1 FROM cur WHERE pool.tier > ct OR (pool.tier = ct AND (pool.score < cs OR (pool.score = cs AND pool.id > cid))))
ORDER BY tier, score DESC, id LIMIT :limit_plus_one;
```
CTEs whose parameter is NULL/empty are replaced by an empty CTE (`SELECT NULL AS row_id, NULL AS b WHERE 0`) because FTS5 rejects an empty MATCH string.

## 5. similarity() (pg_trgm, C-locale semantics)

### 5.1 Algorithm (exact)
1. Words = maximal runs of ASCII `[A-Za-z0-9]`. Every other character (including all non-ASCII: `é`, `ü`, CJK) is a separator. This is what the 1a fixtures show: the disposable Postgres runs `initdb --no-locale -E UTF8` (C locale), where pg_trgm's `t_isalnum` is false for multibyte characters (`café` vs `cafe` = 0.5, any CJK title = 0).
2. Lowercase ASCII only (`to_ascii_lowercase`; never Unicode lowercase here: `'İ'.to_lowercase()` would create an ASCII `i`).
3. For each word `w`: pad as `"  " + w + " "` (two leading spaces, one trailing) and take every 3-character window. A 1-letter word `a` yields `"  a"`, `" a "`.
4. Trigram set = union over words, deduplicated.
5. `similarity(a, b) = shared / (|A| + |B| - shared)` computed in **f32** (`shared as f32 / union as f32`), returned to SQL as the f64 widening of that f32 (pg returns float4: 32/35 is reported as 0.9142857193946838). If either set is empty the result is 0 (`"" , ""` = 0, `"x", ""` = 0).
6. Register with `FunctionFlags::SQLITE_UTF8 | SQLITE_DETERMINISTIC`; NULL argument -> NULL.

### 5.2 Worked examples (1a `fixtures/similarity/pairs.json`; computed by the reference implementation in `check-schema.js`)
| a | b | trigrams of a | \|A\| | \|B\| | shared | union | similarity |
|---|---|---|---|---|---|---|---|
| `ab` | `abc` | `  a`, ` ab`, `ab ` | 3 | 4 | 2 | 5 | 0.4000000059604645 (2/5 as f32) |
| `café` | `cafe` | `  c`, ` ca`, `caf`, `af ` (é is a separator) | 4 | 5 | 3 | 6 | 0.5 |
| `it's` | `its` | `  i`, ` it`, `it `, `  s`, ` s ` | 5 | 4 | 2 | 7 | 0.2857142984867096 |
| `hello world` | `world hello` | 12 (word order is irrelevant) | 12 | 12 | 12 | 12 | 1 |
| `ünïcödé title` | `unicode title` | `n`, `c`, `d` words + `title` | 12 | 14 | 6 | 20 | 0.30000001192092896 (passes `%` at 0.3) |
| `日本語のタイトル` | `日本語のタイトル2` (after NFKC of `２`) | none | 0 | 2 | 0 | - | 0 |
| `implement the login page` | `implement the login pages` | 25 | 25 | 26 | 24 | 27 | 0.8888888955116272 (>= 0.88: duplicate) |
| `design token revocation` | `design token revocation flow` | 24 | 24 | 29 | 24 | 29 | 0.8275862336158752 (< 0.88: not a duplicate) |
| `pelicans migrate along coastlines` | `pelicans migrate along coastline` | 34 | 34 | 33 | 32 | 35 | 0.9142857193946838 |
| `duplicate detection threshold` | `duplicate detection thresholds` | 29 | 29 | 30 | 28 | 31 | 0.9032257795333862 |
All 62 pairs: max |diff| = 0 and identical trigram sets to `show_trgm()` (`check-schema.js` section 4).

### 5.3 Thresholds
- `PROBABLE_DUPLICATE = 0.88` (contributions.ts:62), the only constant at both call sites :77 (batch pairs) and :389 (probe against heads). The 1a capture confirmed the spec's "$3/$6" are this same constant.
- `0.3` is the pg_trgm default for `%` in search (read.ts strict match). Comparison is `>=` in both places, on the f32 value widened to f64 (compare against `0.88_f64` exactly as Postgres compared float4 with numeric 0.88 cast to float8: `0.8888889 >= 0.88` true).

### 5.4 norm_title and duplicate detection (spec 8.2 item 14)
`norm_title(x)` (Rust function, also registered in SQL) = NFKC (`unicode-normalization`), Unicode lowercase, trim (Unicode whitespace, as JS `trim`), collapse `\s+` to one space: exactly `normalize()` at contributions.ts:59, which produced the fixture's `a`/`b` from `raw_a`/`raw_b` (62/62 equal, `check-schema.js`).
Duplicate probe (S41 in translation.md): a node is a probable duplicate of an existing head of the same type when `norm_title(head.title)` or `norm_title(alias)` for any head alias equals `norm_title(new title)` or `norm_title(new alias)`, or `similarity(norm_title(head.title), norm_title(new title)) >= 0.88`. Batch pairs (S36): `similarity(norm_title(a), norm_title(b)) >= 0.88` for same-type items i < j, computed in Rust.
Differences from Node, both accepted: (1) Postgres normalised the stored side with `lower()` in the C locale (ASCII only) and `trim()` (spaces only), so Node missed an exact-title duplicate when the stored title had non-ASCII uppercase (`ÄÖÜ` vs `äöü`); the port normalises both sides the same way and reports it. (2) The stored side of the similarity probe was `lower(normalize(title, NFKC))` without trim/collapse; similarity ignores whitespace and ASCII case, so the only possible difference is a character whose Unicode lowercase produces an ASCII letter after NFKC (U+0130 `İ`), which the port treats as a letter on both sides.
Search (`%`, strpos) does not NFKC the query or titles, as Postgres.

## 6. Hosted-locale note
Production Postgres (Supabase) may run a UTF-8 locale in which `é`, `ü` and CJK letters are word characters for pg_trgm and `lower()` folds them. The port follows the C-locale behaviour that the Node test suite and the 1a fixtures exercise. Switching to Unicode word characters later is a one-line change in the word splitter (5.1 step 1) and would change similarity only for titles with non-ASCII letters; it is listed as an open owner decision in the handoff.

## 7. Measured comparison: two FTS tables vs similarity/instr scan (spec 8.2 item 12, zoom-out proposal)
Command: `node .agents/specs/tools/check-schema.js --bench` (Node 24.22 `node:sqlite`, SQLite 3.53.4, in-memory, Windows 11 laptop; similarity is a JS UDF, so the similarity rows are an upper bound: the Rust function avoids the JS boundary per row). 5000 synthetic head nodes in one project, 6-word titles and 60-word bodies from an 88-word vocabulary (seeded, identical data in both variants). Median of 15 runs, two runs of the script:

| Measure | Two tables (porter + trigram) | Porter only (substring by scan) |
|---|---|---|
| Bulk insert of 5000 nodes | 1532-1638 ms | 857-1031 ms |
| Database size | 14.4 MB | 7.2 MB |
| Porter MATCH `trigram AND stemming` (2175 rows) | 1.46-1.92 ms | 1.39-1.48 ms |
| Substring `gram st` over title+body (214 rows) | 0.59-0.60 ms (trigram MATCH + instr recheck) | 3.37-4.18 ms (instr scan) |
| Similarity `>= 0.3` scan over head titles (50 rows) | 21-31 ms (JS UDF) | 20-21 ms (JS UDF) |
| Whole strict tier (2317 rows) | 29.6-41.7 ms | 28.2-30.5 ms |

Both variants return identical row sets (the trigram path with recheck found the same 214 rows as the scan).
Findings: (1) the similarity branch needs a scan of all visible head titles in either design: an FTS5 trigram index cannot prefilter pg_trgm similarity soundly (pg trigrams include the padded word-boundary grams `"  a"`, `" ab"` that FTS5 trigrams never contain, so `ab` vs `abc` = 0.4 shares no FTS5 trigram). (2) The trigram table makes the substring branch 6-7x faster but doubles the file and makes bulk inserts about 1.6x slower; at 5000 nodes the absolute saving is about 3 ms per text query, small next to the similarity scan.
Recommendation: keep the locked default (two tables) for ticket 2b: it is exact, already specified and tested here, and the cost (disk, insert time) is acceptable for a local app. Dropping `graph_nodes_tri` later is a single migration plus a builder flag with identical results; offer it to the owner if file size becomes a concern. No change to the default is proposed.

## 8. Reproduction
- Schema checks, FK audit, trigger behaviour, similarity oracle: `node .agents/specs/tools/check-schema.js`
- Measurements: `node .agents/specs/tools/check-schema.js --bench`
- Ticket verification: `sqlite3 :memory: ".read .agents/specs/schema.sql" "PRAGMA foreign_key_check;"` and `sqlite3 :memory: ".read .agents/specs/schema.sql" ".schema" | wc -l`
- SQL call-site list (translation.md section 5): parse each kept file with the TypeScript compiler API and print the first argument of every `.query(...)` call (153 sites in `packages/{access,api,board-sync,graph}/src`; none in `packages/mcp`).
