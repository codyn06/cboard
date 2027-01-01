# cboard

One workspace for you and your AI agents: notebooks, canvases, documents and a project knowledge graph in one desktop app.

**[Download for Windows, macOS or Linux](https://codyn06.github.io/cboard/)**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="web-downloader/images/canvas-dark.png">
  <img alt="The Canvas tab of the cboard desktop app, with three phone screens for a hiking app and notes below them" src="web-downloader/images/canvas-light.png">
</picture>

- **Stored on your computer.** Projects live in one local SQLite database and work offline. There is no account, and cboard itself never calls an AI model.
- **Built for agents.** The app includes an MCP server with 20 tools. Claude Code, Codex, Cursor and other clients read the graph, record decisions, and edit notebooks and canvases. It needs no token and accepts connections from your computer only.
- **Works together, even offline.** Share a project with a `cboard://join` link through a `cboard-relay` server that you can run yourself. Edits merge on their own.
- **Knows your code.** `cboard sync` adds a repository's files, symbols and imports to the graph.

## A look inside

The pictures show a made-up project about a hiking app.

**Notebooks.** Type and draw on the same page.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="web-downloader/images/notebooks-dark.png">
  <img alt="The Notebooks tab, with typed text and an ink drawing of a mountain ridge on a grid page" src="web-downloader/images/notebooks-light.png">
</picture>

**Documents.** Typed documents, and your repository's Markdown files.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="web-downloader/images/documents-dark.png">
  <img alt="The Documents tab, with a plan that has headings, bullets and a checklist" src="web-downloader/images/documents-light.png">
</picture>

**Knowledge graph.** What agents have researched, decided and planned, each with its source. You read it; only agents write it.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="web-downloader/images/graph-dark.png">
  <img alt="The Graph tab, with linked questions, findings, requirements, decisions and tasks" src="web-downloader/images/graph-light.png">
</picture>

## Quick start

### Desktop app

1. Get the installer for Windows (`.msi`), macOS (`.dmg`) or Linux (`.AppImage` or `.deb`) from the [download page](https://codyn06.github.io/cboard/) or [GitHub Releases](https://github.com/codyn06/cboard/releases/latest). The downloads are not code-signed yet, so your system may warn you.
2. Open **cboard** and create a project. Closing the window keeps the app and its MCP server running in the system tray. Quit from the tray menu, or turn this off in **Settings**.
3. Connect your agents. Either point an MCP client at `http://127.0.0.1:3847/mcp`, which uses the project open in the app, or use the command-line tool below.

### Command-line tool

In the app, turn on **Settings > General > Keep the cboard command up to date**. That installs the `cboard` command, and updates it with the app. Without the app, download the archive for your system from the same page and put `cboard` on your `PATH`. Then:

```sh
cboard setup   # once per computer: connects Claude Code, Claude Desktop, Antigravity and Codex (--dry-run previews it)
cboard init    # in each repository: links it to a project
cboard sync    # adds the repository's code to the graph
```

[Using cboard](docs/guides/using-cboard.md) lists what these commands change. Other MCP clients can run the same server that `setup` configures:

```json
{
  "mcpServers": {
    "cboard": {
      "command": "cboard",
      "args": ["mcp"]
    }
  }
}
```

`cboard mcp` serves the repository's project. It forwards to the running app, so open views update. If nothing is running, it reads a local project straight from the database.

Claude Desktop has no repository folder, so it uses the project open in the cboard app: keep the app running with a project open. Restart Claude Desktop after `setup`.

### Without the app

`cboard serve` runs the same server on its own, with no web page:

```sh
cboard serve                          # http://127.0.0.1:3847, using the app's database
cboard serve --project "My Project"   # answer MCP calls for one project
```

If the app already uses port 3847, pass `--port <N>` and set `server` in `.cboard.json` to match. HTTP clients can choose a project with the path `/mcp/p/<uuid>` or the header `X-Cboard-Project: <uuid>`.

Coming from v0.3.0? See [Moving from v0.3.0](docs/guides/using-cboard.md#moving-from-v030).

## Share a project

Sharing connects computers through a `cboard-relay` server. The relay stores the project unencrypted, so use one you trust, and send the invite link privately: anyone who has it can read and edit the project. You can also share from the app with **Share**.

```sh
# Share a project and print an invite link
cboard sync share <PROJECT_ID> --relay https://relay.example.com

# Join from another computer
cboard sync join "cboard://join?..."

# Check the connection
cboard sync status
```

## Configuration and building from source

- **Agent setup:** `cboard setup` once per machine, `cboard init` once per repository. Per-repository templates (`.mcp.json.example`, `.cboard.json.example`, `.claude/settings.json.example`) can be copied instead; the active copies are gitignored so personal agent or editor settings are never committed.
- **Environment variables (no `.env` required):** The Rust binaries do not load `.env` files. Optional process environment variables:
  - `CBOARD_DATA_DIR` — SQLite database and session key directory (defaults to the OS app-data directory).
  - `CBOARD_RELAY_BIND`, `CBOARD_RELAY_DATA_DIR`, `CBOARD_RELAY_ADMIN_KEY` — bind address, storage path, and admin key for `cboard-relay` (and `cboard sync share`).
- **Desktop builds & forks:** `scripts/package-desktop.sh` builds the installers; see [CONTRIBUTING.md](CONTRIBUTING.md).

## Documentation

- [Using cboard](docs/guides/using-cboard.md): set up agents, bind a repository, sync, share, troubleshooting.
- [Developing cboard](docs/development.md): workspace setup, builds, tests, local development.
- [Oracle Cloud relay setup](deploy/oracle-relay/): systemd unit, Caddyfile, and setup script for `cboard-relay`.
- `cboard sync|connect|check|brief` ([crates/cboard-context](crates/cboard-context)): code-layer sync and repository connect, built into the `cboard` binary.
- [Product definition](docs/product-definition.md): the canonical requirements. [All documents](docs/README.md).

## Contributing and license

Contributors start with [CONTRIBUTING.md](CONTRIBUTING.md), then [docs/development.md](docs/development.md). Coding agents follow [AGENTS.md](AGENTS.md).
Licensed under the [MIT License](LICENSE).
