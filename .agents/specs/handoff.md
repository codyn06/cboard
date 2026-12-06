# cboard Rust + SQLite Migration — Morning Handoff

Branch: `rust-port` (local only; not pushed, no PR opened, `main` untouched).
Scope guardrail check: `git diff --stat main -- apps packages scripts docs tests .github package.json` is empty.

## 1. Completed Work by Ticket

| Ticket | Commit | Summary |
| --- | --- | --- |
| 0 | `a552381`, `6579b6f` | Stage 1 research inventory, migration spec, ticket breakdown, web dist path fix (`apps/web/dist/site`). |
| 1a | `b17ba72` | HTTP/WS/MCP contract spec (`.agents/specs/contract.md`), ESM capture script (`.agents/specs/tools/capture-golden.js`), golden fixtures under `.agents/specs/fixtures/` (incl. 62 `pg_trgm` similarity pairs, 10,752-row Cedar truth table, 23 MCP tools + 2 prompts, WS transcripts). |
| 1b | `1894125` | SQLite DDL (`.agents/specs/schema.sql`), PL/pgSQL-to-Rust translation table (`.agents/specs/translation.md`), FTS5 Porter + trigram search and `pg_trgm` similarity design (`.agents/specs/search.md`). |
| 2a | `196d0df` | Cargo workspace (`crates/cboard-{core,storage,server,cli}`), GNU `rust-toolchain.toml`, UUIDv7, ISO-ms timestamps, fractional indexing, Cedar-equivalent policy evaluator, error taxonomy, trait seams (`Clock`, `IdGen`, `HookSink`, `PolicyHook`), `norm_title` + `similarity`, idempotent SQLite migration runner (`0001_init.sql`). |
| 2b | `1c87407` | Graph storage, atomic `submit_contribution` (up to 200 items, conflict/similarity detection, warnings, idempotent replay), FTS5 Porter + trigram search with keyset cursors, reads, documents, health, node visibility, CB451 archived guard. |
| 2c | `ff347c1` | Projects (create + default boards + 50-project cap, archive/restore/rename/visibility/delete), journal CRUD/done, PAT tokens (`cbp_`, SHA-256 hash, 25-token active cap), users, and Rust-side `access::authorize` verified against the Cedar truth table. |
| 3a | `513613f` | Axum server with local-mode session cookie minting, HMAC CSRF + Origin checks, `/v1/auth/config` (404), `/v1/session`, `/v1/session/logout`, `/v1/account/display-name`, project/journal/token/member routes, and static SPA serving from `CBOARD_WEB_DIST` (`apps/web/dist/site`). |
| 3b | `4b5a554` | Closed `/v1/graph/*` REST set (whoami, projects, project, query, nodes, edges, documents tree/pages/export, views, POST contributions with 200 KB cap), R5 error mapping table, Host/Origin DNS-rebinding guard. |
| 3c | `d5340bd` | Board HTTP (`GET /v1/projects/:id/boards`, `GET|PUT /v1/boards/:boardId/files/:sha256`), WebSocket `/ws/boards/:board_id` protocol v1 (hello/snapshot/ops/ack/delta/presence coalescing/perm/ping/pong, rate limits, close codes, human-beats-agent exact ties), and agent element storage write + socket fan-out. |
| 4a | `db26da4` | Hand-rolled stateless POST-only Streamable HTTP MCP at `/mcp` and `/mcp/p/:project_id` with 14 graph tools, `orient`/`record` prompts, anonymous 1 MiB / 10 s limits, and JSON-RPC protocol parity. |
| 4b | `023bb74` | Remaining 9 MCP board and journal tools (23 tools total), `apply_ai_board_ops` whitelist/versioning/fractional-index engine, and `render_board_snapshot` stub returning `SNAPSHOT_UNAVAILABLE` (`isError: true` in HTTP 200). |
| 4c | `b3ea1da` | `cboard-cli`: `serve [--data-dir] [--port] [--host] [--web-dir] [--open]`, `db migrate [--data-dir]`, `--version`, `CBOARD_DATA_DIR` / `CBOARD_WEB_DIST` / OS default resolution, persistent 0600 session secret, <1 s cold start (29 ms in release smoke). |
| 5 | *(this commit)* | Standalone `web-downloader/index.html`, Prettier formatting of copied crate JSON fixtures + `web-downloader/index.html`, full Rust + JS/TS verification gates, and this handoff document. |

## 2. Deviations from Spec

- **Toolchain pinning (2a):** `rust-toolchain.toml` pins `stable-x86_64-pc-windows-gnu` rather than bare `stable` because the local rustup default host is MSVC and no MSVC linker is installed.
- **SQLite reader connections (2a/3a):** `Db::reader()` opens a fresh `query_only` SQLite connection per read rather than maintaining a pooled connection set. Writes serialize through one WAL connection inside `spawn_blocking`.
- **Cookie value prefix (3a):** Uses `v1.` matching Node's `session.ts` rather than the `v.` shorthand written in spec section 8.1.
- **Route dispatch & `/v1/graph/*` anonymous reads (3a/3b):** Unmatched routes return 404 before session checks so dropped routes (`/v1/dev/session`, `/v1/auth/session`, `/v1/device/*`, `/v1/oauth/*`) always return 404. `GET /v1/graph/*` without a cookie or token serves anonymous public reads while still minting a session cookie; `GET /` mints the cookie first so `apps/web` parallel boot calls arrive authenticated.
- **Host/Origin guard on `/v1/graph/*` (3b):** Applies the MCP SDK's DNS-rebinding Host/Origin check on `/v1/graph/*` (403 JSON-RPC error envelope) to match Node's shared handler.
- **Prettier formatting of crate fixtures (5):** Because `.prettierignore` cannot be edited under Ticket 5 guardrails and Prettier scans `crates/`, all JSON fixture copies under `crates/*/tests/fixtures/` and `crates/cboard-server/src/mcp/tools.json` were formatted with `npx prettier --write`, and `cargo test --workspace` was re-run afterward (all 228 tests pass).
- **Small validation shortcuts (documented in code with `shortcut:`):**
  - `z.url` validation checks scheme + host rather than full WHATWG URL parsing (2b).
  - `journal::Query.since` accepts RFC 3339 or bare dates (`Timestamp::parse_lenient`), not arbitrary JS `Date` strings (2c).
  - Transport-level body read errors map to 413 (`BODY_TOO_LARGE` / `SIZE_LIMIT`) (3a/3b/4a).
  - MCP Zod-style validation reports multiple invalid optional properties in alphabetical order rather than schema declaration order (4a/4b).
  - `promptPhrase` strips a hand-listed set of `Cf` format characters instead of a full Unicode category table (4a).
  - `create_ai_board` validates schema length before trimming whitespace (4b).
  - Lone UTF-16 surrogates in WS frames close with `4400 invalid_frame` (serde_json rejects the frame) rather than per-element `invalid` (3c).

## 3. Known Parity Gaps (Accepted by Spec)

- **Search ranking order:** SQLite FTS5 (`porter unicode61` + `trigram`) + Rust `similarity()` approximates Postgres `websearch_to_tsquery` + `pg_trgm`. Exact `similarity()` matches all 62 captured Postgres pairs within `1e-6`, and keyset cursor pagination is deterministic, but cross-engine result ordering is best-effort.
- **`/legacy` UI and evidence-loop routes:** Intentionally dropped (`/v1/operations*`, `/v1/workspaces*`, Sources/Claims/Snapshot panels, `packages/authorization`, OAuth/device/invitations/compaction).
- **Board snapshots (`render_board_snapshot`):** Authorizes, loads the board, and enforces the 5,000-element / 8 MiB budget, then returns `SNAPSHOT_UNAVAILABLE` (`isError: true` inside HTTP 200) because Playwright/Chromium rendering is out of scope for the local binary.
- **Single-user local auth:** One local owner user (`display_name = "You"`, `email = null`) owns all projects; multi-user member/invitation mutation routes are not mounted (`GET /v1/projects/:id/members` returns the owner list as required by `apps/web`).
- **Node `cboard` code-context sync CLI (`packages/code-context`):** Stays on the Node side; the Rust server accepts its contributions over `/v1/graph/.../contributions` and `/mcp`.

## 4. Exact Commands to Build and Run

### Prerequisites (Windows GNU environment)

Ensure MSYS2 UCRT64 `gcc` and Cargo are on `PATH`, and set `CARGO_TARGET_DIR` outside the repository:

```powershell
$env:PATH = "C:\msys64\ucrt64\bin;C:\Users\nguye\.cargo\bin;" + $env:PATH
$env:CARGO_TARGET_DIR = "C:\cboard-target"
```

### Build the Web Bundle and Release Binary

```powershell
npm run build:web
cargo build --release -p cboard-cli
```

### Run Database Migrations (Standalone, Idempotent)

```powershell
C:\cboard-target\release\cboard.exe db migrate --data-dir C:\tmp\cboard-data
```

### Start the Local Server

```powershell
C:\cboard-target\release\cboard.exe serve --data-dir C:\tmp\cboard-data --port 5393 --web-dir apps/web/dist/site
```

Optional flags and environment variables:
- `--data-dir PATH` (or `CBOARD_DATA_DIR`; defaults to `%LOCALAPPDATA%\cboard` on Windows, `~/Library/Application Support/cboard` on macOS, `$XDG_DATA_HOME/cboard` or `~/.local/share/cboard` on Linux)
- `--web-dir PATH` (or `CBOARD_WEB_DIST`; defaults to `apps/web/dist/site`)
- `--host HOST` (default `127.0.0.1`), `--port N` (default `5393`), `--open` (open browser automatically)
- `cboard --version`

### Connect an MCP Client (e.g. Claude Code)

1. Open `http://127.0.0.1:5393`, create a project, and issue an Agent Token (`cbp_...`) from the project's **Agent tokens** dialog.
2. Register the local MCP endpoint:

```powershell
claude mcp add --transport http cboard-local http://127.0.0.1:5393/mcp --header "Authorization: Bearer <cbp_token>"
```

## 5. Verification Results (Ticket 5)

All automated checks executed on branch `rust-port`:
- `npx prettier --check web-downloader/index.html` — passed
- `cargo fmt --all --check` — passed
- `cargo clippy --workspace --all-targets -- -D warnings` — passed
- `cargo test --workspace` — passed (228 tests passed, 0 failed)
- `cargo build --release -p cboard-cli` — passed
- `npm run format:check` — passed
- `npm run lint` — passed
- `npm run typecheck` — passed
- `git diff --stat main -- apps packages scripts docs tests .github package.json` — empty

Live full-stack smoke pass (Rust + SQLite release binary, `apps/web` browser UI, and Antigravity MCP client):
- Started `cboard.exe serve --data-dir C:\tmp\cboard-smoke --port 5393 --web-dir apps/web/dist/site --open`, created project `cboard-test`, and issued a PAT (`graph:read`, `graph:contribute`, `graph:context`, `board:read`, `board:write`).
- Verified all 6 live Antigravity MCP calls against `http://127.0.0.1:5393/mcp`: `whoami`, `list_projects`, `submit_contribution` (applied node + edge, zero warnings/conflicts), `query_graph`, `apply_ai_board_ops` (enforced `SERVER_METADATA` rejection on `isDeleted`, then applied rectangle `version: 1, seq: 1`), and `add_journal_entry` (AI journal entry with tags).
- Confirmed `apps/web` browser UI renders and operates end-to-end against the Rust server.

## 6. Open Decisions & Next Steps for the Owner

1. **Optional additional client smoke:** Run `claude mcp add` against `http://127.0.0.1:5393/mcp` if Claude Code client parity also needs a live check (Antigravity MCP + `apps/web` browser UI smoke already passed).
2. **Release packaging & CI:** Decide whether to add a GitHub Actions workflow (cross-compiling `cboard-windows-x86_64.zip`, `cboard-macos-{aarch64,x86_64}.tar.gz`, `cboard-linux-x86_64.tar.gz` and bundling `apps/web/dist/site` or embedding it). `web-downloader/index.html` is already wired to `codyn06/cboard`.
3. **Post-parity roadmap:** Decide when to implement `cboard-lua` against the existing `Clock` / `IdGen` / `HookSink` / `PolicyHook` seams in `cboard-core`, and whether to add a read-connection pool in `cboard-storage`.
4. **Branch integration:** Review `rust-port` commits and authorize merging/pushing when ready (no push or PR has been created).
