# cboard

Local-first whiteboards, knowledge graphs, and docs—built in Rust and SQLite for humans and AI agents.

- **100% Local-First (Rust + SQLite).** Instant startup, full offline support, and all projects, boards, and graph nodes stored in a single local SQLite database—no accounts or cloud lock-in.
- **AI-Native via MCP.** Built-in Streamable HTTP MCP server (22 tools) so Claude, Cursor, or Codex can orient from the knowledge graph, record decisions, and draw on AI whiteboards in the currently open project—no tokens required.
- **Live + Offline Collaboration.** Share any project with a `cboard://join` invite link powered by Loro CRDTs and the lightweight self-hostable `cboard-relay` binary.
- **Code layer for any language.** `npx @codyn06/cboard sync` adds symbols and imports from your repository to the graph.

**[Download cboard → https://codyn06.github.io/cboard/](https://codyn06.github.io/cboard/)**

![Example project graph with typed nodes and relationships](docs/images/project-graph.png)

## Quick start

### Desktop App

1. Download the native installer for Windows (`.msi`), macOS (`.dmg`), or Linux (`.AppImage`) from [codyn06.github.io/cboard](https://codyn06.github.io/cboard/) or [GitHub Releases](https://github.com/codyn06/cboard/releases/latest).
2. Install and launch **cboard**, then open a project. Closing the window minimizes it to the system tray so the built-in MCP server stays available at `http://127.0.0.1:3847/mcp`.
3. Point your MCP client (`.mcp.json`) at `http://127.0.0.1:3847/mcp` (zero-token localhost access, automatically scoped to the project open in the window).

### Headless CLI + MCP

Extract the `cboard` binary for your platform, place it on your `PATH`, and start the local server (default `127.0.0.1:5393`):

```sh
cboard serve --open
# Or pin a specific active project for headless MCP usage (ID or title):
cboard serve --project "My Project"
```

Connect Claude, Cursor, or Codex via `.mcp.json` (no auth headers needed):

```json
{
  "mcpServers": {
    "cboard": {
      "type": "http",
      "url": "http://127.0.0.1:5393/mcp"
    }
  }
}
```

Pass `--port 3847` to match the Desktop App port, or omit `--data-dir` to share the OS default SQLite database with the Desktop App.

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

## Documentation

- [Using cboard](docs/guides/using-cboard.md): connect, sync, check, tokens, agents, inviting teammates, troubleshooting.
- [Developing cboard](docs/development.md): workspace setup, Rust/web builds, tests, local development.
- [Hosting runbook](docs/runbooks/hosting.md): legacy hosted mode, sign-in, MCP OAuth, and backups ([release](docs/runbooks/release.md), [backup](docs/runbooks/backup.md)).
- [Oracle Cloud relay setup](deploy/oracle-relay/): systemd unit, Caddyfile, and setup script for `cboard-relay`.
- [`@codyn06/cboard` package](packages/code-context/README.md): code-layer sync CLI, flags, and supported languages.
- Requirements: [product definition](docs/product-definition.md), [plan](docs/plans/local-milestone.md), [owner decisions](docs/decisions/product-redefinition-2026-11-02.md); conventions in [AGENTS.md](AGENTS.md).

## Contributing and license

Contributors start with [docs/development.md](docs/development.md) and [AGENTS.md](AGENTS.md).
Licensed under the [MIT License](LICENSE).
