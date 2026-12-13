# cboard

Local-first whiteboards, knowledge graphs, and docs—built in Rust and SQLite for humans and AI agents.

- **100% Local-First (Rust + SQLite).** Instant startup, full offline support, and all projects, boards, and graph nodes stored in a single local SQLite database—no accounts or cloud lock-in.
- **AI-Native via MCP.** Built-in Streamable HTTP MCP server (27 tools) so Claude, Cursor, or Codex can orient from the knowledge graph, record decisions, and draw on AI whiteboards in the currently open project—no tokens required.
- **Live + Offline Collaboration.** Share any project with a `cboard://join` invite link powered by Loro CRDTs and the lightweight self-hostable `cboard-relay` binary.
- **Code layer for any language.** `cboard sync` adds symbols and imports from your repository to the graph.

**[Download cboard → https://codyn06.github.io/cboard/](https://codyn06.github.io/cboard/)**

![Example project graph with typed nodes and relationships](docs/images/project-graph.png)

## Quick start

### Desktop App

1. Download the native installer for Windows (`.msi`), macOS (`.dmg`), or Linux (`.AppImage`) from [codyn06.github.io/cboard](https://codyn06.github.io/cboard/) or [GitHub Releases](https://github.com/codyn06/cboard/releases/latest).
2. Install and launch **cboard**, then open a project. Closing the window minimizes it to the system tray so the built-in MCP server stays available at `http://127.0.0.1:3847/mcp`.
3. Copy `.mcp.json.example` to `.mcp.json` (gitignored) to point your MCP client at `http://127.0.0.1:3847/mcp` (zero-token localhost access, automatically scoped to the project open in the window).

### Headless CLI + MCP

Extract the `cboard` binary for your platform, place it on your `PATH`, and start the local server (default `127.0.0.1:3847`, the same port as the Desktop App):

```sh
cboard serve --open
# Or pin a specific active project for headless MCP usage (ID or title):
cboard serve --project "My Project"
```

Connect Claude, Cursor, or Codex by copying `.mcp.json.example` to `.mcp.json` (no auth headers needed; `cboard connect` also adds an `X-Cboard-Project` header that binds calls to your project whatever the window has open):

```json
{
  "mcpServers": {
    "cboard": {
      "type": "http",
      "url": "http://127.0.0.1:3847/mcp"
    }
  }
}
```

Omit `--data-dir` to share the OS default SQLite database with the Desktop App. Port in use (for example the Desktop App is running)? `cboard serve --port <N>` and set `server` in `.cboard.json` to match.

Upgrading an existing setup: rerun `cboard connect` so a local `.mcp.json` gets the `X-Cboard-Project` header, and change any `127.0.0.1:5393` server URL in `.cboard.json` or `.mcp.json` to `3847`.

### Live + Offline CRDT Sync

Share a local project through any `cboard-relay` instance and invite teammates with a single URI:

```sh
# Share a project and generate a cboard://join invite URI
cboard sync share <PROJECT_ID> --relay https://relay.example.com

# Join from another machine
cboard sync join "cboard://join?..."

# Check peer sync state
cboard sync status
```

## Configuration & Building from Source

- **Optional local setup templates:** Copy `.mcp.json.example` → `.mcp.json`, `.cboard.json.example` → `.cboard.json`, or `.claude/settings.json.example` → `.claude/settings.json` as needed. The active copies are gitignored so personal agent or editor settings are never committed.
- **Environment variables (no `.env` required):** The Rust binaries do not load `.env` files. Optional process environment variables:
  - `CBOARD_DATA_DIR` — SQLite database and session key directory (defaults to the OS app-data directory).
  - `CBOARD_WEB_DIST` — serve the web UI from a local directory instead of the embedded bundle.
  - `CBOARD_RELAY_BIND`, `CBOARD_RELAY_DATA_DIR`, `CBOARD_RELAY_ADMIN_KEY` — bind address, storage path, and admin key for `cboard-relay` (and `cboard sync share`).
  - `CBOARD_WEB_PORT`, `CBOARD_API_ORIGIN`, `CBOARD_WEB_TLS_CERT`, `CBOARD_WEB_TLS_KEY` — optional Vite dev-server overrides in `apps/web/vite.config.ts`.
- **Desktop builds & forks:** `crates/cboard-desktop/tauri.conf.json` enables signed updater artifacts pointing at upstream releases. For unsigned local builds without `TAURI_SIGNING_PRIVATE_KEY`, disable updater artifacts:
  ```sh
  cd crates/cboard-desktop
  npx --yes @tauri-apps/cli@2 build --config '{"bundle":{"createUpdaterArtifacts":false}}'
  ```
  Forks publishing their own signed desktop installers should update `identifier`, `plugins.updater.pubkey`, and `plugins.updater.endpoints` in `crates/cboard-desktop/tauri.conf.json`.

## Documentation

- [Using cboard](docs/guides/using-cboard.md): connect, sync, check, tokens, agents, inviting teammates, troubleshooting.
- [Developing cboard](docs/development.md): workspace setup, Rust/web builds, tests, local development.
- [Hosting runbook](docs/runbooks/hosting.md): legacy hosted mode, sign-in, MCP OAuth, and backups ([release](docs/runbooks/release.md), [backup](docs/runbooks/backup.md)).
- [Oracle Cloud relay setup](deploy/oracle-relay/): systemd unit, Caddyfile, and setup script for `cboard-relay`.
- `cboard sync|connect|check|brief` ([crates/cboard-context](crates/cboard-context)): code-layer sync and repository connect, built into the `cboard` binary (the `@codyn06/cboard` npm package is retired).
- Requirements: [product definition](docs/product-definition.md), [plan](docs/plans/local-milestone.md), [owner decisions](docs/decisions/product-redefinition-2026-11-02.md); conventions in [AGENTS.md](AGENTS.md).

## Contributing and license

Contributors start with [docs/development.md](docs/development.md) and [AGENTS.md](AGENTS.md).
Licensed under the [MIT License](LICENSE).
