# Developing cboard

For contributors working in this repository. To use cboard from another repository, see
[the user guide](guides/using-cboard.md).

Requirements are in `product-definition.md`, terms in `../GLOSSARY.md`, and conventions in
`../AGENTS.md`.

## Requirements

- **Rust**, stable toolchain. The workspace is `crates/`.
- **Node.js 24+** and npm, for the React app in `apps/web` that the server embeds.
- **Linux only:** the desktop libraries listed in `.github/workflows/checks.yml` (Tauri and GPUI).

There is no database to install. The server creates a SQLite file in its data directory and
applies the migrations in `crates/cboard-storage/migrations` when it starts.

## Quick start

Always pass a throwaway `--data-dir` and `--port 0` in development. Without them the server opens
your real database and takes port 3847, which the installed desktop app uses.

```sh
npm install
npm run build:web      # the React app that cboard-server embeds
cargo run -p cboard-cli -- serve --data-dir /tmp/cboard-dev --port 0
```

The server prints its address, for example `cboard listening on http://127.0.0.1:4100`. Open it in a
browser. There is no login: the local server treats you as the owner. A new data directory has no
projects, so create one in the app.

Rerun `npm run build:web` after changing `apps/web`, or use the dev server below.

## Clients

| Client | Status | Run it |
| --- | --- | --- |
| GPUI desktop (`crates/cboard-desktop-gpui`) | Primary client, and the desktop app `release.yml` builds. See `../CONTRIBUTING.md` for local installers | `cargo run -p cboard-desktop-gpui -- --data-dir /tmp/cboard-dev --port 0` |
| Tauri desktop (`crates/cboard-desktop`) | The desktop app up to v0.3.0. No longer released; CI still builds it until it is removed | Takes no `--data-dir` flag: it opens your real database. See `../CONTRIBUTING.md` for local builds |
| React app (`apps/web`) | Served at `/`, and shown by the Tauri app | `cboard serve`, or the dev server below |
| `/next` (`crates/cboard-web`) | Deprecated. No new features. It re-exports the shared notes code from `crates/cboard-notes` | `bash scripts/build-next.sh`, then `cboard serve` and open `/next` |

### React dev server

`vite` serves `apps/web` with hot reload and forwards `/v1`, `/mcp` and `/ws` to a running server. It
refuses to start without `CBOARD_API_ORIGIN`, so it can never reach your real server by accident. Use
the address `cboard serve` printed:

```sh
CBOARD_API_ORIGIN=http://127.0.0.1:4100 npm run dev -w @cboard/web
```

In PowerShell:

```powershell
$env:CBOARD_API_ORIGIN = 'http://127.0.0.1:4100'
npm run dev -w @cboard/web
```

Open http://127.0.0.1:5393. `CBOARD_WEB_PORT` changes that port. `CBOARD_WEB_TLS_CERT` and
`CBOARD_WEB_TLS_KEY` (file paths) serve it over HTTPS.

## Checks

Run these before opening a pull request. CI runs the same ones.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

npm run format:check
npm run typecheck
npm run lint
npm test
```

Tests create their own temporary data directories. A new test must do the same and must never read
an installed app's data or call port 3847.

## MCP and the graph

The server answers MCP at `/mcp` (Streamable HTTP) with no token. It accepts loopback `Host` and
`Origin` values only. A call is bound to a project by the path `/mcp/p/<project-id>`, by the header
`X-Cboard-Project`, or else by the project open in the app. The tool definitions are in
`crates/cboard-server/src/mcp/tools.json`.

People only read the graph. Agents write it with `submit_contribution`: the deterministic Reviewer
applies a contribution whole or rejects it with structured conflicts. Nothing in cboard calls a model.

To try agent tools against a development server, set `server` in the test repository's `.cboard.json`
to the printed address, then follow [the user guide](guides/using-cboard.md).

## Layout

| Path | Purpose |
| --- | --- |
| `crates/cboard-core` | Domain rules: graph, scene and policy |
| `crates/cboard-storage` | SQLite storage, search and migrations |
| `crates/cboard-server` | HTTP API, WebSockets, MCP, embedded web apps |
| `crates/cboard-sync`, `crates/cboard-relay` | Loro sync engine, and the relay that connects devices |
| `crates/cboard-context` | Code, docs and issue sync, and agent setup |
| `crates/cboard-cli` | The `cboard` binary |
| `crates/cboard-canvas`, `crates/cboard-graph-layout` | Shared geometry, ink and graph layout |
| `crates/cboard-notes` | Shared notebook, page and block rules, and the scene rows clients read |
| `crates/cboard-desktop-gpui`, `crates/cboard-desktop`, `crates/cboard-web` | Clients, see [Clients](#clients) |
| `apps/web` | React app |
| `packages/board-protocol` | Board sync message types for `apps/web` |
