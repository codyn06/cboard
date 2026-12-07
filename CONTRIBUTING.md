# Contributing to cboard

Thank you for helping improve **cboard**!

## Prerequisites

- **Rust** (stable toolchain matching `Cargo.toml`)
- **Node.js** `>= 24` and **npm**

## Workspace layout

- `crates/cboard-core/` — domain rules, policy logic, graph/board validation
- `crates/cboard-storage/` — SQLite storage, FTS5 search, migrations
- `crates/cboard-server/` — HTTP API, WebSocket sync, and local Streamable HTTP MCP (`/mcp`)
- `crates/cboard-cli/` — `cboard` CLI binary (`serve`, `db`, `sync`)
- `crates/cboard-desktop/` — Tauri v2 desktop wrapper embedding the web app and local server
- `crates/cboard-sync/` & `crates/cboard-relay/` — Loro CRDT sync engine and relay binary
- `apps/web/` — React + TypeScript + Vite web interface (embedded into `cboard` / desktop builds)
- `packages/code-context/` — `@codyn06/cboard` code-layer indexing CLI

## Local development

```sh
npm install
npm run build:web
cargo run -p cboard-cli -- serve --open
```

Because `cboard-server` and `cboard-desktop` embed `apps/web/dist/site`, re-run `npm run build:web` whenever you change frontend files before running Rust binaries or tests that check the embedded bundle.

## Verification

Run the same checks locally that CI runs before opening a pull request:

```sh
# Rust checks
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Web / TypeScript checks
npm run build:web
npm run typecheck
npm run lint
npm run format:check
npm test
npm audit --audit-level=high --omit=dev
```

## Pull request guidelines

1. Keep PRs focused on a single logical change with clear tests for new or changed behavior.
2. Never edit existing committed database migration files (`crates/cboard-storage/migrations/0001_init.sql` or `0002_sync.sql`) in a way that breaks existing local databases; add backwards-compatible migrations if schema changes are needed.
3. Follow the codebase conventions in [AGENTS.md](AGENTS.md) and architecture docs under `docs/`.
