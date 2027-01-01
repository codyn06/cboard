# Contributing to cboard

Thank you for helping improve **cboard**!

## Prerequisites

- **Rust** (native `stable` toolchain matching `Cargo.toml`; `rust-toolchain.toml` is gitignored so every OS uses its own default target—Windows contributors using MSYS2/MinGW GNU can create a local gitignored `rust-toolchain.toml` pinning `stable-x86_64-pc-windows-gnu`)
- **Linux only:** the desktop libraries listed in `.github/workflows/checks.yml`

## Optional Local Setup Templates

Your own agent and MCP settings are gitignored. Normally you need none of these templates: run `cboard setup` once per computer and `cboard init` once per repository ([what they change](docs/guides/using-cboard.md#what-setup-and-init-change)). The templates are alternatives for one repository:

- `.mcp.json.example` → `.mcp.json` (the stdio `cboard mcp` server; it proxies to the Desktop App or `cboard serve` on `3847` and falls back to the local database when none runs)
- `.cboard.json.example` → `.cboard.json` (what `cboard init` writes)
- `.claude/settings.json.example` → `.claude/settings.json` (the `SessionStart` brief hook)

## Optional Environment Variables

No `.env` file is needed or loaded by any Rust binary. Optional process environment variables:

- `CBOARD_DATA_DIR` — override the OS default SQLite data directory (`cboard` CLI and Desktop App)
- `CBOARD_RELAY_BIND`, `CBOARD_RELAY_DATA_DIR`, `CBOARD_RELAY_ADMIN_KEY` — configuration for `cboard-relay` and `cboard sync share`

## Workspace layout

- `crates/cboard-core/` — domain rules, policy logic, graph/board validation
- `crates/cboard-storage/` — SQLite storage, FTS5 search, migrations
- `crates/cboard-server/` — HTTP API, WebSocket sync, and local Streamable HTTP MCP (`/mcp`)
- `crates/cboard-cli/` — `cboard` CLI binary (`serve`, `mcp`, `setup`, `init`, `sync` and more; see `cboard --help`)
- `crates/cboard-desktop-gpui/` — the native desktop app (GPUI) with the local server inside
- `crates/cboard-notes/`, `crates/cboard-canvas/`, `crates/cboard-graph-layout/` — the app's note rules, canvas geometry and graph layout, without UI code
- `crates/cboard-release/` — the latest published release and the signed update download, for the app and `cboard brief`
- `crates/cboard-sync/` & `crates/cboard-relay/` — Loro CRDT sync engine and relay binary
- `crates/cboard-context/` — code-layer indexing, docs/issues import and the connect kit (`cboard sync`, `cboard connect`, ...)

## Local development

```sh
cargo run -p cboard-desktop-gpui -- --data-dir /tmp/cboard-dev --port 0   # the app
cargo run -p cboard-cli -- serve --data-dir /tmp/cboard-dev --port 0      # only the server
```

Always pass a throwaway `--data-dir` and `--port 0`: without them you open your real projects. [docs/development.md](docs/development.md) has more.

### Building the Desktop App Locally (or in a Fork)

`scripts/package-desktop.sh` builds the desktop app and its installers, as `.github/workflows/release.yml` does. It needs [`cargo-packager`](https://github.com/crabnebula-dev/cargo-packager) 0.11.8; the script says how to install it. On Windows, run it in Git Bash with the MSVC toolchain:

```sh
RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc bash scripts/package-desktop.sh x86_64-pc-windows-msvc wix
bash scripts/package-desktop.sh aarch64-apple-darwin app,dmg
bash scripts/package-desktop.sh x86_64-unknown-linux-gnu deb,appimage
```

Installing the result replaces an installed cboard and opens your real data. To try a Windows build without installing it, unpack it with `msiexec /a <file>.msi /qn TARGETDIR=<empty folder>` and run `cboard.exe --data-dir <temp folder> --port 0`.

The installers are not signed. A fork that publishes its own needs its own `identifier` in `crates/cboard-desktop-gpui/packaging/packager.json` and its own `UpgradeCode` in `packaging/main.wxs`.

The app updates itself only from releases signed with the key built into it. A fork needs its own key and
its own releases: make a key pair with `npx @tauri-apps/cli@2.9.0 signer generate --write-keys <file>`, put the private
key and its password in the repository secrets `TAURI_SIGNING_PRIVATE_KEY` and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, and replace `PUBLIC_KEY` (the content of `<file>.pub`) and
`DOWNLOAD_BASE` in `crates/cboard-release/src/update.rs`, and `RELEASE_URL` in
`crates/cboard-release/src/lib.rs`. Never commit the private key. Without the secret, releases are
published without update files and the app sends people to the download page.

## Verification

Run the same checks locally that CI runs before opening a pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# The PDF routes are behind a feature that is off by default
cargo clippy -p cboard-server --all-targets --features pdf -- -D warnings
cargo test -p cboard-server --features pdf
```

## Git hooks

`sh scripts/install-git-hooks.sh` turns on the hooks in `.githooks/`. The pre-commit hook stops changes to `docs/`, so that specs are not edited by accident. When you mean to change them, commit with `ALLOW_SPEC_EDIT=1 git commit`.

## Pull request guidelines

Branch from `main` as `feat/<slug>`, `fix/<slug>` or `chore/<slug>`.

1. Keep PRs focused on a single logical change with clear tests for new or changed behavior.
2. Never edit an existing committed database migration file (`crates/cboard-storage/migrations/*.sql`) in a way that breaks existing local databases; add backwards-compatible migrations if schema changes are needed.
3. Follow the codebase conventions in [AGENTS.md](AGENTS.md) and architecture docs under `docs/`.
