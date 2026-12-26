# Contributing to cboard

Thank you for helping improve **cboard**!

## Prerequisites

- **Rust** (native `stable` toolchain matching `Cargo.toml`; `rust-toolchain.toml` is gitignored so every OS uses its own default target—Windows contributors using MSYS2/MinGW GNU can create a local gitignored `rust-toolchain.toml` pinning `stable-x86_64-pc-windows-gnu`)
- **Node.js** `>= 24` and **npm**

## Optional Local Setup Templates

Active agent, MCP, and local toolchain files are gitignored. Copy any template you want to use locally:

Normally you need none of these: run `cboard setup` once per machine (global `cboard mcp` server and `cboard-graph` skill for Claude Code, Antigravity and Codex, plus a `SessionStart` brief hook for Claude Code and Antigravity only—Codex hooks are untouched, so Codex startup orientation relies on `~/.codex/AGENTS.md` calling `whoami` / `query_graph` when `.cboard.json` is present; `--dry-run` shows the plan) and `cboard init` once per repository (writes `.cboard.json`). The templates are per-repository alternatives:

- `.mcp.json.example` → `.mcp.json` (the stdio `cboard mcp` server; it proxies to the Desktop App or `cboard serve` on `3847` and falls back to the local database when none runs)
- `.cboard.json.example` → `.cboard.json` (what `cboard init` writes)
- `.claude/settings.json.example` → `.claude/settings.json` (the `SessionStart` brief hook)

## Optional Environment Variables

No `.env` file is needed or loaded by any Rust binary. Optional process environment variables:

- `CBOARD_DATA_DIR` — override the OS default SQLite data directory (`cboard` CLI and Desktop App)
- `CBOARD_WEB_DIST` — serve `apps/web` from a directory instead of the embedded bundle (`cboard serve`)
- `CBOARD_RELAY_BIND`, `CBOARD_RELAY_DATA_DIR`, `CBOARD_RELAY_ADMIN_KEY` — configuration for `cboard-relay` and `cboard sync share`
- `CBOARD_WEB_PORT`, `CBOARD_API_ORIGIN`, `CBOARD_WEB_TLS_CERT`, `CBOARD_WEB_TLS_KEY` — Vite dev-server overrides in `apps/web/vite.config.ts`

## Workspace layout

- `crates/cboard-core/` — domain rules, policy logic, graph/board validation
- `crates/cboard-storage/` — SQLite storage, FTS5 search, migrations
- `crates/cboard-server/` — HTTP API, WebSocket sync, and local Streamable HTTP MCP (`/mcp`)
- `crates/cboard-cli/` — `cboard` CLI binary (`serve`, `db`, `sync`)
- `crates/cboard-desktop-gpui/` — the native desktop app (GPUI) with the local server inside; the one we release
- `crates/cboard-desktop/` — the Tauri v2 desktop app released up to v0.3.0; kept building until it is removed
- `crates/cboard-sync/` & `crates/cboard-relay/` — Loro CRDT sync engine and relay binary
- `apps/web/` — React + TypeScript + Vite web interface (embedded into `cboard` / desktop builds)
- `crates/cboard-context/` — code-layer indexing, docs/issues import and the connect kit (`cboard sync`, `cboard connect`, ...)

## Local development

```sh
npm install
npm run build:web
cargo run -p cboard-cli -- serve --open
```

Because `cboard-server` and `cboard-desktop` embed `apps/web/dist/site`, re-run `npm run build:web` whenever you change frontend files before running Rust binaries or tests that check the embedded bundle.

### Building the Desktop App Locally (or in a Fork)

`scripts/package-desktop.sh` builds the GPUI app and its installers, as `.github/workflows/release.yml` does. It needs [`cargo-packager`](https://github.com/crabnebula-dev/cargo-packager) 0.11.8 and Node.js; the script says how to install the packager. On Windows, run it in Git Bash with the MSVC toolchain:

```sh
RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc bash scripts/package-desktop.sh x86_64-pc-windows-msvc wix
bash scripts/package-desktop.sh aarch64-apple-darwin app,dmg
bash scripts/package-desktop.sh x86_64-unknown-linux-gnu deb,appimage
```

Installing the result replaces an installed cboard and opens your real data. To try a Windows build without installing it, unpack it with `msiexec /a <file>.msi /qn TARGETDIR=<empty folder>` and run `cboard.exe --data-dir <temp folder> --port 0`.

The installers are not signed. A fork that publishes its own needs its own `identifier` in `crates/cboard-desktop-gpui/packaging/packager.json` and its own `UpgradeCode` in `packaging/main.wxs`.

#### The Tauri app

`crates/cboard-desktop/tauri.conf.json` has `bundle.createUpdaterArtifacts: true` and points `plugins.updater.pubkey` / `endpoints` at upstream releases. To build an unsigned desktop bundle locally without `TAURI_SIGNING_PRIVATE_KEY`:

```sh
cd crates/cboard-desktop
npx --yes @tauri-apps/cli@2 build --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

If you maintain a fork that publishes its own signed desktop releases, replace `identifier`, `plugins.updater.pubkey`, and `plugins.updater.endpoints` in `crates/cboard-desktop/tauri.conf.json` and configure `TAURI_SIGNING_PRIVATE_KEY` in your fork's GitHub Actions secrets.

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
2. Never edit an existing committed database migration file (`crates/cboard-storage/migrations/*.sql`) in a way that breaks existing local databases; add backwards-compatible migrations if schema changes are needed.
3. Follow the codebase conventions in [AGENTS.md](AGENTS.md) and architecture docs under `docs/`.
