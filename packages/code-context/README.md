# @codyn06/cboard

Command-line client for [cboard](https://github.com/codyn06/cboard) project graphs. Run it in any
repository: it connects the repository to a cboard project, syncs the repository's code layer to the
graph, and checks that the connection works.

Requires Node 20 or newer. No native modules and no install scripts.

```sh
npx @codyn06/cboard connect --project <project-uuid>   # once per repository; rerun to update the kit
npx @codyn06/cboard sync                               # sync the committed code to the graph
npx @codyn06/cboard check                              # is the token accepted, is the project visible?
```

Or install it once and use the `cboard` command directly:

```sh
npm install --global @codyn06/cboard
cboard connect --project <project-uuid>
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
(`version`). Rerun `cboard connect` after upgrading the package to update the kit.

## The token

Create a token in the cboard web app (the "Agent tokens" button in the project header; scopes
`graph:read`, `graph:contribute`, `graph:context`) and save it to `.cboard/token` in the repository
(`connect` adds it to `.gitignore`), or export it as `CBOARD_PAT`. The repository's token file takes
precedence over `CBOARD_PAT`. The token is only ever sent to the default cboard server or to a server you
list in `CBOARD_TRUSTED_SERVERS`.

---

# Deterministic code context

Build with `tsc -b packages/code-context`, then run `npx cboard-context sync` in a connected repository (project, server and token come from `.cboard.json` and the repo token file, as in the connect kit; the token order is a non-default `tokenEnv` variable, the repo token file, then `CBOARD_PAT`; the server defaults to the hosted one). Flags override: `--repo PATH` (default: current directory), `--project UUID`, `--server URL`, `--token-env NAME`, `--state PATH`.

The PAT needs `graph:read` and `graph:context`. Credentials are read from the environment. Scan roots must be clean. The default roots are root package.json, packages/, apps/ and prototypes/mvp/. Only tracked commit blobs are parsed; ignored local files, generated declarations and dependency/output/data directories are excluded. Syntax errors abort before submission.

Runtime: web-tree-sitter **0.27.1** (MIT), with @vscode/tree-sitter-wasm **0.3.1** (MIT). The bundled TypeScript and JavaScript grammars are MIT; upstream package metadata was checked during installation. The earlier tree-sitter-wasms 0.1.13 bundle was incompatible and is not a dependency. Real TS/TSX/JS/JSX parse tests pass.

Repository, modules/directories, files, symbols, manifest configs and dependencies carry repository/commit/path/line provenance. Symbol bodies contain bounded source excerpts, with explicit truncation metadata; no semantic/model summaries are generated. Relative file imports are extracted. Same-file lexical calls, type references and implements relationships are deterministic name heuristics labelled `inferred`; unresolved calls, package aliases, CommonJS and dynamic imports are omitted.

Stable repository-scoped keys reconcile against server state. A same-commit rerun creates no revisions. New commits update source metadata; absent nodes and owned relationships are superseded, never deleted. Overload implementations are traversed. Node and edge pagination must complete before reconciliation. Every batch fits the 50-item/200KB budget (batches are cut at 50 items or 180KB, leaving room for the defaults the server's schema adds) and is atomic; a batch that fails with a server error or statement timeout is retried once as two half-size batches, after the server confirms it never recorded the original; successful earlier batches remain if a later batch conflicts. A rerun resumes reconciliation without trusting local receipt state. Reads use the `/v1/graph` HTTP routes; batches are submitted through the `/mcp` `submit_contribution` tool as base64 (`contribution_b64`), because the CDN firewall in front of the hosted service blocks some code-sync payloads (source excerpts that look like attacks). A server without `contribution_b64` support rejects these calls, so release the server before syncing with a newer client.

The local marker in Git metadata (`--state PATH` overrides) records the last successful snapshot without storing a token. The server remains authoritative. Scripts/migrate-cboard.ts reuses the reviewed pure Phase A parser, reading committed documentation blobs and translating acceptance rows and scoped amendments to the approved vocabulary. It never imports prototype application/server code or writes a store directly.
