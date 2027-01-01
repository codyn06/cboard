# Developing cboard

For contributors working in this repository. To use cboard from another repository, see
[the user guide](guides/using-cboard.md).

Requirements are in the [product definition](product-definition.md), terms in the
[glossary](../GLOSSARY.md), and conventions in [AGENTS.md](../AGENTS.md).

## Requirements

- **Rust**, stable toolchain. The workspace is `crates/`.
- **Linux only:** the desktop libraries listed in `.github/workflows/checks.yml`.

There is no database to install. The server creates a SQLite file in its data directory and
applies the migrations in `crates/cboard-storage/migrations` when it starts.

## Quick start

Always pass a throwaway `--data-dir` and `--port 0` in development. Without them the server opens
your real database and takes port 3847, which the installed desktop app uses.

```sh
cargo run -p cboard-desktop-gpui -- --data-dir /tmp/cboard-dev --port 0   # the app
cargo run -p cboard-cli -- serve --data-dir /tmp/cboard-dev --port 0      # only the server
```

There is no login: the local server treats you as the owner. A new data directory has no projects, so
create one in the app. `cboard serve` prints its address, for example
`cboard listening on http://127.0.0.1:4100`. It answers `/v1`, `/mcp`, `/ws/scene` and `/healthz`; `/`
is only a short note, because there is no web app.

## The desktop app

`crates/cboard-desktop-gpui` is the only client. It runs the server inside its own process.

- **Tray.** Closing the window keeps the process, the server and MCP running. The tray icon has Open,
  Copy MCP URL and Quit. When the desktop has no tray (some Linux ones), or "Keep running in the tray"
  is off in Settings, closing the window quits. `--server-url` and the benchmark flags never use the
  tray.
- **One app per data directory.** A second start with the same `--data-dir` shows the running app's
  window and exits; its other flags are ignored. The lock is `desktop.lock` in the data directory, and
  `desktop.instance` holds the running app's port and token.
- **Unsaved edits.** Quitting and closing save first and ask if that fails. In a read-only project,
  leaving the project or page asks before it drops edits that cannot be saved.

`../CONTRIBUTING.md` says how to build installers.

## Checks

Run these before opening a pull request. CI runs the same ones, with every
test on Linux and a smaller set on Windows and macOS.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# `pdf` is off by default, so the commands above skip its code
cargo clippy -p cboard-server --all-targets --features pdf -- -D warnings
cargo test -p cboard-server --features pdf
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
| `crates/cboard-server` | HTTP API, the scene WebSocket and MCP |
| `crates/cboard-sync`, `crates/cboard-relay` | Loro sync engine, and the relay that connects devices |
| `crates/cboard-context` | Code, docs and issue sync, and agent setup |
| `crates/cboard-cli` | The `cboard` binary |
| `crates/cboard-canvas`, `crates/cboard-graph-layout` | Geometry, ink and graph layout, without UI code |
| `crates/cboard-notes` | Notebook, page and block rules, and the scene rows the app reads |
| `crates/cboard-release` | The latest published release, and downloading a signed one, for the app and `cboard brief` |
| `crates/cboard-desktop-gpui` | The desktop app |
| `crates/cboard-testdir` | Temporary folders for tests, deleted also when a server still has a file in them open. Dev-dependency only |

## Update files

The app updates itself from two files `.github/workflows/release.yml` adds to a release: `update.json`
(the version, and each platform's file with its size and SHA-256) and `update.json.sig`, its signature.
The format and the checks are in `crates/cboard-release/src/update.rs`; installing is in
`crates/cboard-desktop-gpui/src/install.rs`. A release tag has to match the version in `Cargo.toml`,
or the job fails. Running the workflow by hand signs with a throwaway key, which tries the signing
without the real one. Debug builds never update themselves.
