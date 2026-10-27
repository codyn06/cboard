# Current combined-diff invariant audit

Run: `d5-closeout-2026-10-27-run01`, 2026-10-27. HEAD
`2a7ca4cbefd3d89b1c0ac399051d287c641ad93f` with dirty working tree.
Read-only auditor examined tracked changes and relevant untracked custom-board,
Excalidraw, migration and test files. Graphify query succeeded; actual source and
diffs superseded stale graph/STATE claims. This is a scoped audit, not proof of
all requirements.

No invariant violations found in the reviewed changes. Risks retained:

- INV-2: `prototypes/excalidraw/src/adapter.ts`, `difference`, skips comparison
  for a previously verified version/versionNonce. Same-stamp mutations can escape
  projection repair; stored ink is separate and immutable. Parent corrected the
  unconditional authority comments; comparison documentation now discloses this.
- WB-04: `tests/browser/custom-board.spec.ts`, `BACKPRESSURE_midstroke`, injects
  failure before the first append. Partially durable chunks remain unverified.
- Execution constraint: `tests/integration/global-setup.ts`, `loginRole`, can
  ALTER shared roles' cluster-wide attributes and rotate passwords. The initial
  npm test attempt exited for missing admin URL before any DB connection. Do not
  rerun this setup unchanged under the user's no-role-attribute-change constraint.
  Preserving direct least-privilege logins requires provisioned role credentials
  and read-only validation, or a separately authorized fixture change.
- INV-18/T14: migration 002 enforces mutually consistent review/audit records,
  not independent authentication. The trusted operation service rejects agent
  review; the accepted DB boundary is preserved.

Visual connectors remain presentation objects (WB-09); card caches are disposable
(WB-10); cleanup does not write original points (INV-2). No new semantic write
path or dependency change found. Migration 002/history and D5=B are approved.

Graphify AST update completed after the comment correction. SQL extraction was
unavailable because tree_sitter_sql is absent; the auditor reviewed SQL directly.
