# @codyn06/cboard

Command-line client for [cboard](https://github.com/codyn06/cboard) project graphs. Run it in any
repository: it connects the repository to a cboard project, syncs the repository's code layer to the
graph, and checks that the connection works.

Requires Node 20 or newer. No native modules and no install scripts.

```sh
npx @codyn06/cboard connect                          # browser login and project selection
npx @codyn06/cboard sync                               # sync the committed code to the graph
npx @codyn06/cboard check                              # is the token accepted, is the project visible?
npx @codyn06/cboard connect --goal "<one line>"        # record the project goal as a requirement node
npx @codyn06/cboard issues sync                        # mirror GitHub issues, link closed ones to the files their PRs changed
npx @codyn06/cboard docs sync                          # import README, docs/ and ADRs into the graph
```

Or install it once and use the `cboard` command directly:

```sh
npm install --global @codyn06/cboard
cboard connect
cboard sync
cboard check
```

`cboard --help` lists the commands, `cboard <command> --help` the flags, `cboard --version` the version.

## What `cboard connect` writes

`.cboard.json` (server, project, token file), the committed kit in `.cboard/`, the `cboard` entry in
`.mcp.json`, the SessionStart hooks in `.claude/settings.json`, a marked block in `AGENTS.md`, and the
`cboard-graph` Claude Code skill. The hooks, the token-header helper and the MCP launcher run the kit in
`.cboard/` with `node`, never `npx`, so sessions start fast, work offline and run a version-pinned copy.
The kit comes from this package: `.cboard/package.json` records the package version that wrote it
(`version`). Rerun `cboard connect` after upgrading the package to update the kit; it changes nothing else when nothing
changed. `cboard connect` also keeps the generated files on LF with a marked `# cboard:start` ...
`# cboard:end` block in `.gitattributes`, and, with `--client <gemini|agy|codex|cursor|vscode>` (repeatable; `--codex` is `--client codex`), registers that agent with the per-project OAuth URL `<server>/mcp/p/<projectId>` (no token in its config; the agent signs in in the browser). Codex is also trusted in `~/.codex/config.toml` and signed in automatically when a terminal is attached; `agy` runs `agy mcp add` (or edits `~/.gemini/config/mcp_config.json`); `connect` then checks the registration and prints one line per agent.

## The token

`cboard connect` opens browser device login and saves the token to the repository's ignored
`.cboard/token` file. To configure a repository before signing in, use
`cboard connect --project <project-uuid> --no-login`, then save a token manually.

Create a token in the cboard web app (the "Agent tokens" button in the project header; members pick
`graph:read`, `graph:contribute` and `graph:context`, viewers are read-only) and save it to `.cboard/token` in the repository
(`connect` adds it to `.gitignore`), or export it as `CBOARD_PAT`. The repository's token file takes
precedence over `CBOARD_PAT`. The token is only ever sent to the default cboard server or to a server you
list in `CBOARD_TRUSTED_SERVERS`. `connect` logs in only when neither holds a usable token; to renew a
working token early, run `connect --renew` (user guide, "Renewing tokens").

Developing inside a cboard checkout: `npx @codyn06/cboard@<version> …` there runs the workspace package, whose
`dist` may be stale. Rebuild it first (`npx tsc -b packages/code-context`) or run the published copy from outside
the checkout (`npx --prefix "$env:TEMP" @codyn06/cboard@<version> …`).

---

# Deterministic code context

Run `npx @codyn06/cboard sync` in a connected repository (`cboard-context` remains as an alias of the same command) (project, server and token come from `.cboard.json` and the repo token file, as in the connect kit; the token order is a non-default `tokenEnv` variable, the repo token file, then `CBOARD_PAT`; the server defaults to the hosted one). Flags override: `--repo PATH` (default: current directory), `--project UUID`, `--server URL`, `--token-env NAME`, `--state PATH`.

The PAT needs `graph:read` and `graph:context`. Credentials are read from the environment. Scan roots must be clean. The default roots are root package.json, packages/, apps/ and prototypes/mvp/. Only tracked commit blobs are parsed; ignored local files, generated declarations and dependency/output/data directories are excluded. Syntax errors abort before submission.

Runtime: web-tree-sitter **0.27.1** (MIT), with @vscode/tree-sitter-wasm **0.3.1** (MIT). The bundled TypeScript and JavaScript grammars are MIT; upstream package metadata was checked during installation. The earlier tree-sitter-wasms 0.1.13 bundle was incompatible and is not a dependency. Real TS/TSX/JS/JSX parse tests pass.

Repository, modules/directories, files, symbols, manifest configs and dependencies carry repository/commit/path/line provenance. Symbol bodies contain bounded source excerpts, with explicit truncation metadata; no semantic/model summaries are generated. Relative file imports are extracted. Same-file lexical calls, type references and implements relationships are deterministic name heuristics labelled `inferred`; unresolved calls, package aliases, CommonJS and dynamic imports are omitted.

Stable repository-scoped keys reconcile against server state. A same-commit rerun creates no revisions. New commits update source metadata; absent nodes and owned relationships are superseded, never deleted. Overload implementations are traversed. Node and edge pagination must complete before reconciliation. Node batches are capped at 50 items and relationship batches at 200. Both are cut at 180 KB to leave room for server defaults and are atomic; a batch that fails with a server error or statement timeout is retried once as two half-size batches, after the server confirms it never recorded the original; successful earlier batches remain if a later batch conflicts. A rerun resumes reconciliation without trusting local receipt state. Reads use the `/v1/graph` HTTP routes; batches are submitted through the `/mcp` `submit_contribution` tool as base64 (`contribution_b64`), because the CDN firewall in front of the hosted service blocks some code-sync payloads (source excerpts that look like attacks). A server without `contribution_b64` support rejects these calls, so release the server before syncing with a newer client.

The local marker in Git metadata (`--state PATH` overrides) records the last successful snapshot without storing a token. The server remains authoritative. Scripts/migrate-cboard.ts reuses the reviewed pure Phase A parser, reading committed documentation blobs and translating acceptance rows and scoped amendments to the approved vocabulary. It never imports prototype application/server code or writes a store directly.

## Adding a language

Languages are parsed by an adapter (`src/adapters/`), found by the language name from the table in `src/languages.ts`. A language without an adapter still gets file nodes. To add one:

1. **Grammar.** Use a wasm from `@vscode/tree-sitter-wasm` (`grammar: { builtin: "name" }`), or vendor one: put the file in `grammars/`, add an entry to `grammars/manifest.json` (`file`, `source`, `version`, `sha256`, `licence`), copy the licence text into `grammars/LICENSES/`, and use `grammar: { vendored: "name" }`. The loader refuses a file whose sha256 differs from the manifest.
2. **Queries.** Add `queries/<dir>/symbols.scm` (capture `@symbol` on declarations; `@function` marks a function-valued variable) and `queries/<dir>/imports.scm` (capture `@import` on the statement and `@source`, or `@source.string` for a quoted literal). Files are found relative to the module URL, so they work from `src` and from `dist`. Grammars differ: a node type the grammar lacks makes the query fail to compile, so write one query set per grammar family.
3. **Adapter.** Add a `LanguageAdapter` in `src/adapters/` and register it in `src/adapters/index.ts`. Optional parts: `resolveImport` (turn a specifier into a file of the snapshot, or `undefined`) and `uses` (extra heuristics such as same-file calls; their edges are labelled `inferred`).
4. **Language table.** Make sure `src/languages.ts` maps the extensions (and shebang interpreters) to the language name the adapter is registered under.
5. **Fixture test.** Add a small fixture repository and a test that snapshots the extracted nodes and edges (see `tests/unit/code-context-adapters.test.ts`).
