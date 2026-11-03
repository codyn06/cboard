# Deterministic code context

Build with `tsc -b packages/code-context`, then run `npx cboard-context sync --project UUID --repo PATH --server http://127.0.0.1:5394 --token-env CBOARD_PAT`.

The PAT needs `graph:read` and `graph:context`. Credentials are read from the environment. Scan roots must be clean. The default roots are root package.json, packages/, apps/ and prototypes/mvp/. Only tracked commit blobs are parsed; ignored local files, generated declarations and dependency/output/data directories are excluded. Syntax errors abort before submission.

Runtime: web-tree-sitter **0.27.1** (MIT), with @vscode/tree-sitter-wasm **0.3.1** (MIT). The bundled TypeScript and JavaScript grammars are MIT; upstream package metadata was checked during installation. The earlier tree-sitter-wasms 0.1.13 bundle was incompatible and is not a dependency. Real TS/TSX/JS/JSX parse tests pass.

Repository, modules/directories, files, symbols, manifest configs and dependencies carry repository/commit/path/line provenance. Symbol bodies contain bounded source excerpts, with explicit truncation metadata; no semantic/model summaries are generated. Relative file imports are extracted. Same-file lexical calls, type references and implements relationships are deterministic name heuristics labelled `inferred`; unresolved calls, package aliases, CommonJS and dynamic imports are omitted.

Stable repository-scoped keys reconcile against server state. A same-commit rerun creates no revisions. New commits update source metadata; absent nodes and owned relationships are superseded, never deleted. Overload implementations are traversed. Node and edge pagination must complete before reconciliation. Every batch fits the 200-item/200KB budget and is atomic; successful earlier batches remain if a later batch conflicts. A rerun resumes reconciliation without trusting local receipt state.

The local marker in Git metadata (`--state PATH` overrides) records the last successful snapshot without storing a token. The server remains authoritative. Scripts/migrate-cboard.ts reuses the reviewed pure Phase A parser, reading committed documentation blobs and translating acceptance rows and scoped amendments to the approved vocabulary. It never imports prototype application/server code or writes a store directly.
