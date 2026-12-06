# Tickets (Stage 3): ~12 atomic, dependency-ordered, each sized for <= 50 turns

Global rules for every ticket: see spec section 0 (guardrails). Stop rule: on the 3rd identical failure stop and write the root blocker to `.agents/specs/log/<ticket>.md`.
Every ticket ends with: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (tickets 1a/1b have no Rust and run only their own checks), and `git status --short` showing no changes outside the allowed paths.
Fixtures from 1a are the acceptance oracle for later tickets: `.agents/specs/fixtures/**`.

## 1a. HTTP/MCP contract spec + golden response capture
- Depends on: none (human pre-run: Postgres 17 at C:/Program Files/PostgreSQL/17/bin, node_modules installed)
- Crates/paths touched: none (no Rust)
- Files: `.agents/specs/contract.md`, `.agents/specs/tools/capture-golden.js` (plain ESM .js, `/* global */` header), `.agents/specs/fixtures/**` (.json, one file per request), `.agents/specs/fixtures/INDEX.md`
- Acceptance criteria:
  - contract.md lists every route in spec section 4 with method, auth, request schema, response schema, status/error codes, limits, taken from code + fixtures (incl. the remaining `/v1/graph/*` GET routes at mcp/src/index.ts 1130-1242, `GET /v1/graph/projects` shape, `/v1/projects/:id/members` shape if called by apps/web).
  - capture-golden.js starts the Node stack against a disposable Postgres (reuse `scripts/disposable-postgres.js` read-only, do not edit it), seeds with `scripts/dev-seed.js` data, runs a scripted scenario (session, create project, journal CRUD, token issue, graph contribute/query/node/edges/paths/changes/activity/health/documents/views, board list/file PUT/GET, WS hello/ops/presence/revoke transcript, all 23 MCP tools + 2 prompts incl. error cases CB451 archived) and writes normalised JSON fixtures (ids/timestamps replaced by placeholders with a type tag).
  - Fixtures include pg-captured `similarity()` pairs (>= 40, spanning thresholds used at contributions.ts:77,389) and a Cedar truth table: evaluateGraphPolicy over kind x action x public x member x writer x scopes x surface.
  - The script writes only under `.agents/specs/`; `git status` shows only `.agents/specs/**` changes.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `node .agents/specs/tools/capture-golden.js --out .agents/specs/fixtures`
  - `git status --short`
  - `npx eslint .agents/specs/tools/capture-golden.js (must pass or file lists justified globals)`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 1b. SQLite DDL, PL/pgSQL-to-Rust translation table, search/similarity design
- Depends on: 1a (fixtures inform column types)
- Crates/paths touched: none (no Rust)
- Files: `.agents/specs/schema.sql` (full DDL for the kept tables), `.agents/specs/translation.md` (every one of the 43 SECURITY DEFINER functions, triggers and the 75 SQL snippets in graph/api/board-sync mapped to Rust function or SQLite construct), `.agents/specs/search.md`
- Acceptance criteria:
  - schema.sql loads cleanly into the stock `sqlite3` CLI (3.53) with `PRAGMA foreign_keys=ON` and contains no REGEXP/custom function in DDL; FTS5 porter + trigram tables and triggers keep them in sync; immutability triggers carry `CBxxx:` message prefixes.
  - translation.md covers: cboard_create_project (+default boards, seq init, 50-project cap), archive/restore/rename/visibility/delete project, token issue/revoke, journal guards, whiteboard guards (R3), graph head/sequence advance guards, graph_node_public, document pages (014), project settings (022); and states drop/keep for each of migrations 001-025.
  - search.md defines the FTS query builder (websearch grammar subset), tiers, scoring, short-query fallback, similarity algorithm (pg_trgm-compatible) and NFKC normalisation, with worked examples from the 1a pair fixtures.
  - A list of every FK from kept tables to dropped tables is empty (verified by script).
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `sqlite3 :memory: ".read .agents/specs/schema.sql" "PRAGMA foreign_key_check;"`
  - `sqlite3 :memory: ".read .agents/specs/schema.sql" ".schema" | wc -l`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 2a. Cargo workspace scaffold, toolchain, core types, migration runner smoke test
- Depends on: 1b
- Crates/paths touched: `Cargo.toml`, `rust-toolchain.toml`, `crates/cboard-core`, `crates/cboard-storage`, `crates/cboard-server` (empty lib), `crates/cboard-cli` (empty bin)
- Files: core: `ids.rs` (UUIDv7 newtype, v7 validation), `time.rs` (ISO-ms UTC formatting/parsing), `frac_index.rs` (fractional indexing compatible with the `fractional-indexing` npm package), `policy.rs` (decision fn + `Action/PrincipalKind/Scope/Role`, truth-table test from 1a), `error.rs`, `seams.rs`; storage: `migrations/0001_init.sql` (from schema.sql), `db.rs` (open(PathBuf), pragmas, writer/reader), `migrate.rs`
- Acceptance criteria:
  - `cargo --version` and `rustc --version` print the pinned GNU toolchain; workspace builds on x86_64-pc-windows-gnu with bundled SQLite (FTS5 + trigram available: `SELECT sqlite_compileoption_used('ENABLE_FTS5')` = 1) .
  - UUIDv7 and ms-timestamp round-trip tests; fractional-index vectors match values generated by the npm package (captured in 1a or generated by a small node one-liner stored under `.agents/specs/fixtures/frac-index.json`).
  - Policy truth table passes all rows from the 1a fixture; `cboard-core` and `cboard-storage` have no `std::process` and no direct `std::fs` use outside `Path` handling in storage `open` (grep check).
  - `migrate` is idempotent (second run no-op) and creates every kept table; immutable-table trigger test: UPDATE/DELETE raises `CB...` typed error.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo --version`
  - `cargo build --workspace`
  - `cargo test --workspace`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
  - `rg -n "std::process" crates/cboard-core crates/cboard-storage (expect no matches)`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 2b. Graph storage, contributions conflict/similarity, Porter+trigram FTS5 search
- Depends on: 2a
- Crates/paths touched: `crates/cboard-storage` (graph module), `crates/cboard-core` (graph types, registry from packages/graph/src/registry.ts + types.ts)
- Files: `graph/{contributions,read,search,documents,health,visibility}.rs`, tests under `crates/cboard-storage/tests/graph_*.rs`
- Acceptance criteria:
  - submit_contribution semantics: atomic, up to 200 items, conflicts apply nothing, warnings ORPHAN_NODE/STATUS_UNKNOWN/WEAK_RELATION, supersede handling, idempotent re-submit, revision numbering identical to fixtures.
  - Reads: query (text, filters, traversal depth), node+edges paging, edges since/namespace/layers, paths, changed_since (with retentionGap rule), activity, health, document tree/pages/export, node public visibility; results semantically equal to fixtures (id sets; order where Node tests assert order).
  - `similarity()` registered as a rusqlite scalar function; matches all 1a pg pairs within 1e-6; NFKC normalisation test with composed/decomposed titles.
  - archived project => CB451 typed error on contribution insert.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo test -p cboard-storage graph_`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 2c. Projects, journal, tokens, users/members/auth_identities, access checks
- Depends on: 2a (parallel-safe with 2b)
- Crates/paths touched: `crates/cboard-storage` (projects/journal/tokens/access modules), `crates/cboard-core`
- Files: `projects.rs`, `journal.rs`, `tokens.rs`, `users.rs`, `access.rs`, tests `crates/cboard-storage/tests/{projects,journal,tokens,access}.rs`
- Acceptance criteria:
  - create_project: validation (title 1..200 trimmed, visibility), 50-project cap (CB409), owner membership, default Human board + AI board (created_by_kind 'system') + whiteboard_seq; archive/restore/rename/visibility/delete with tombstone events and the same CB4xx errors as the Node functions.
  - journal: list/create/update/delete/done with the limits (title 200, body 20000, 10 tags x 40), human vs AI journal rule, archived hidden, cursor paging.
  - tokens: issue (cbp_ + 43 base64url, SHA-256 hex stored, shown once), list, revoke, expiry (days), scopes validation, active-token cap; `whoami`/authenticate return role, scopes, readOnly, daysRemaining.
  - access: `authorize(principal, project, action)` combines membership + policy from core for human, agent, anonymous; public-project rules match the policy truth table.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo test -p cboard-storage projects journal tokens access`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 3a. Server: session/auth/CSRF, projects, journal, tokens, static web serving
- Depends on: 2c
- Crates/paths touched: `crates/cboard-server` (app, session, csrf, routes/projects|journal|tokens|account, static), `crates/cboard-cli` (minimal main to run it for tests)
- Files: `app.rs`, `session.rs`, `csrf.rs`, `errors.rs`, `routes/*.rs`, `static_files.rs`, tests `crates/cboard-server/tests/http_*.rs`
- Acceptance criteria:
  - GET /v1/auth/config => 404; GET /v1/session => 200 + cookie + body fields exactly as spec section 2; mutation without CSRF/Origin => 403 CROSS_SITE_REJECTED; unknown route => 404; wrong method => 405 METHOD_NOT_ALLOWED.
  - All section 4 project/journal/token/account routes semantically equal to fixtures (status, error code, field names/types).
  - Static: serves `CBOARD_WEB_DIST` (default `apps/web/dist/site`) with SPA fallback; reserved prefixes not shadowed; missing index.html => clear startup error.
  - Smoke (human step after `npm run build:web`): apps/web loads at `http://127.0.0.1:<port>/`, shows the project list and can create a project.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo test -p cboard-server http_`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 3b. `/v1/graph/*` REST routes
- Depends on: 2b, 3a
- Crates/paths touched: `crates/cboard-server` (routes/graph.rs, auth bearer+cookie-read rules)
- Files: `routes/graph.rs`, tests `crates/cboard-server/tests/graph_http.rs`
- Acceptance criteria:
  - Every route in R4 (+ those enumerated by 1a) matches fixtures; POST contributions: Bearer only (cookie ignored), `application/json` else 415 CONTENT_TYPE, > 200000 bytes => 413 SIZE_LIMIT, invalid JSON 400 INVALID_JSON; GET reads accept cookie sessions and anonymous public reads.
  - Error mapping table (R5) implemented once in `errors.rs` and unit-tested row by row.
  - apps/web Graph, Docs views load against the server (human smoke).
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo test -p cboard-server graph_http`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 3c. Boards: HTTP GET/PUT + WebSocket /ws/boards/:board_id + agent ops store
- Depends on: 2c, 3a
- Crates/paths touched: `crates/cboard-storage` (boards module), `crates/cboard-core` (board protocol types, element validation), `crates/cboard-server` (routes/boards.rs, ws.rs)
- Files: `boards.rs` (storage: listBoards, scene read, element upsert with version/tie rules, files with quota, seq/log), `ws.rs`, `routes/boards.rs`, tests `ws_*.rs`, `board_http.rs`
- Acceptance criteria:
  - WS protocol v1 per R3: hello/snapshot (lastSeq resync), ops/ack (accepted/rejected with reasons), delta broadcast, presence coalesced 50 ms, ping/pong, heartbeat 30 s, hello timeout 10 s (4408), frame limits (4413), rate limit (4429), binary frame 4400, duplicate hello 4400.
  - Permission: re-checked on hello and every ops batch; revoked => 4403 without ack; viewer ops => each element `read_only`; role change => `perm`; expired session => 4401; anonymous read of public project; agents refused (4403/BROWSER_ONLY on HTTP).
  - Human beats agent on exact version tie (version bumped); agent cannot touch human boards/elements (42501-equivalent), version must increase, element size 262144 / file 5 MiB / quota 50 MiB.
  - Board HTTP: list boards, file PUT 201/200 and GET with sha256 check; same-origin and BROWSER_ONLY rules.
  - Transcript tests replay the 1a WS fixtures; two-client convergence test.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo test -p cboard-server ws_ board_http`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 4a. Stateless Streamable HTTP MCP: graph tools + orient/record prompts
- Depends on: 2b, 2c, 3b
- Crates/paths touched: `crates/cboard-server` (mcp/{transport,tools_graph,prompts,auth}.rs)
- Files: `mcp/*.rs`, tests `crates/cboard-server/tests/mcp_graph.rs`
- Acceptance criteria:
  - `/mcp` and `/mcp/p/:project_id`: POST only (else 405 `{code:"METHOD_NOT_ALLOWED"}`), JSON-RPC initialize/tools/list/tools/call/prompts/list/prompts/get/ping, stateless (no session id), JSON responses; Host/Origin allow-list (loopback default); bearer `cbp_`; anonymous public reads only; protected tool without token => 401 invalid_token; batch from anonymous => 400 BATCH_NOT_ALLOWED; body cap/deadline.
  - Tools implemented: list_projects, whoami, get_project, query_graph, get_graph_node, query_graph_edges, graph_paths, graph_changed_since, graph_activity, submit_contribution, get_contribution_status, graph_guide, graph_health, render_view (14); prompts orient and record with the same text as index.ts:925-962.
  - tools/list names, descriptions, inputSchema property names/types/required equal the fixtures; tool errors use `isError` + `{code,message,retryable}`.
  - A real MCP client smoke (human step): `claude mcp add` with a PAT against `http://127.0.0.1:<port>/mcp` lists tools.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo test -p cboard-server mcp_graph`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 4b. MCP board + journal tools, render_view check, SNAPSHOT_UNAVAILABLE stub
- Depends on: 4a, 3c
- Crates/paths touched: `crates/cboard-server` (mcp/tools_board.rs, tools_journal.rs)
- Files: `mcp/tools_board.rs`, `mcp/tools_journal.rs`, tests `mcp_board.rs`, `mcp_journal.rs`
- Acceptance criteria:
  - Tools: list_boards, read_human_board, read_ai_board, render_board_snapshot (authorize + read scene, then `SNAPSHOT_UNAVAILABLE` 503 isError), create_ai_board, apply_ai_board_ops, list_journal_entries, add_journal_entry, update_journal_entry (9); total with 4a = 23 tools (assert `tools/list` length 23).
  - apply_ai_board_ops: up to 200 ops / 1 MiB, create base_version 0, update/delete exact base_version, server-assigned id/version/nonce/fractional index/provenance, raw-element whitelist and per-type validation as in agent.ts; human-created elements untouched; stale => current element returned.
  - Scopes: board:read/board:write/graph:contribute enforced; agents write the AI journal only.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo test -p cboard-server mcp_board mcp_journal`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 4c. cboard-cli: serve, db migrate, CBOARD_DATA_DIR
- Depends on: 3a (can run after 3a; final wiring after 4b)
- Crates/paths touched: `crates/cboard-cli`
- Files: `main.rs`, `config.rs`, `serve.rs`, `migrate.rs`, tests `crates/cboard-cli/tests/cli.rs`
- Acceptance criteria:
  - `cboard serve [--data-dir PATH] [--port N] [--host 127.0.0.1] [--web-dir PATH]`: data dir from flag, else `CBOARD_DATA_DIR`, else OS default; creates dir, runs migrations, creates the single user and a persistent session secret (file in data dir, 0600 where supported), prints the URL; starts in under 1 s on an empty data dir (measured and logged).
  - `cboard db migrate [--data-dir PATH]` idempotent, prints applied versions; `cboard --version`.
  - Only this crate reads env vars, resolves OS dirs, or opens a browser (opt-in `--open`).
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `cargo test -p cboard-cli`
  - `cargo build --release -p cboard-cli`
  - `cargo run --release -p cboard-cli -- serve --data-dir <tmp>` (smoke, then stop)
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## 5. web-downloader, full Rust gates, npm run format:check && npm run lint && npm run typecheck, morning handoff
- Depends on: all
- Crates/paths touched: `web-downloader/index.html`, `.agents/specs/handoff.md`, `.agents/specs/log/*.md`
- Files: `web-downloader/index.html`, `.agents/specs/handoff.md`
- Acceptance criteria:
  - web-downloader per spec section 5; passes Prettier and has no external requests except the optional Releases API call.
  - `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` green; release build succeeds.
  - `npm run format:check && npm run lint && npm run typecheck` passes unchanged (run in a checkout that has node_modules; Rust files and `.agents/` are ignored by Prettier/ESLint); `git diff --stat main -- apps packages scripts docs .github package.json` is empty.
  - handoff.md: what is done per ticket, deviations from spec, known parity gaps (search order, /legacy, snapshots), exact commands to run the app, and the open decisions for the owner.
- Verification (exact commands; `CARGO_TARGET_DIR` set outside the repo):
  - `npx prettier --check web-downloader/index.html`
  - `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
  - `npm run format:check && npm run lint && npm run typecheck`
  - `git diff --stat main -- apps packages scripts docs .github package.json`
- Commit rule: One commit on branch `rust-port` only if the owner authorised commits; message `rust-port(<ticket>): <summary>` + Co-Authored-By trailer; the tree compiles and the listed checks pass before the commit; never `main`, never push.

## Amendments (egm round 1, authoritative; see spec section 8)
- **1a** also captures: full MCP `initialize`, `tools/list` (23), `prompts/list`, `prompts/get` fixtures; pg_trgm similarity pairs incl. thresholds 0.3 and 0.88; the Cedar truth table including the 3 forbid rules; the 10 s/1 MiB anonymous MCP limits; dev-minted-session scenario (`CBOARD_API_DEV_MINT_TOKEN`); WS rate-limit transcript (30 batches/s burst 60). Local-mode session, `/members`, logout, cookie-early-mint are spec-defined: 1a writes them into `contract.md` as spec-defined, not captured. Helper is `.js` with `/* global */` header (no .mjs/.ts).
- **1b** also: exact list of regex CHECKs, json/array uses and kept SECURITY DEFINER functions (spec 8.2 items 14-17); board guard mapping table (item 19); a measured comparison of two-FTS-table vs similarity-scan on a 5k-node synthetic set; stopword list.
- **2a** also: assert SQLite >= 3.44 at open; copy needed fixtures into `crates/*/tests/fixtures/`; `users.email` nullable; UUID TEXT lowercase; `norm_title` + `similarity` registered.
- **2b** also: keyset cursor determinism test (no loops/skips), merged_into lifecycle, FTS rowid triggers, heads-only search.
- **3a** also: cookie minted on `GET /`, any `GET /v1/*` and `/v1/session`; mandatory `/members` and `/tokens` shapes; DELETE project rules; CSRF_REJECTED/CROSS_SITE_REJECTED/415/405 behaviours; `CBOARD_WEB_DIST`; `/v1/device/projects` and `/v1/oauth/grants` => 404.
- **3b** also: closed REST set only (everything else 404; non-GET 405 "Read-only endpoint.").
- **3c** also: WS rate limits (30 batches/s burst 60; 120 frames/s burst 240; 32 pending; 8 MiB unsent => close 1013) and board HTTP error codes (spec 8.2 item 20).
- **4a** also: notifications => 202 empty; anonymous 1 MiB/10 s limits; protected-tool set; 403 forbidden vs 401 invalid_token on project URLs; `list_journal_entries` limit 1..10.
- **4b** also: `SNAPSHOT_UNAVAILABLE` is an `isError` tool result inside HTTP 200.
