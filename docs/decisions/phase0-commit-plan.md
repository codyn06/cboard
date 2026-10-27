# Phase 0 final commit proposal — approved

The user accepted the foundations/prototype gate for **B, custom hybrid board**, on
2026-10-27. This proposal describes the remaining changes against HEAD `2a7ca4c` on
`feat/phase0-contract-review`. At proposal time nothing was staged, committed or pushed.
The user has since explicitly authorized selective staging and all five commits.
The implementation order is PostgreSQL, Excalidraw, custom-board, shared browser,
then acceptance/evidence, so both prototypes precede the final shared server configuration.
Phase 1 work has not started and is not authorized; do not push.

## Accepted result and evidence

- Run05: **119 integration +15 unit passed**; full browser run **93 passed /1 failed**,
  including **custom-board 51 passed**. The Excalidraw dense active-save check failed
  at **149.1 ms >100 ms** and remains failed with its threshold unchanged.
- The user accepted that failure as a limitation of the unselected comparison
  prototype. No further Phase 0 Excalidraw optimization is required.
- Format, lint, typecheck, both builds and the changed-code audit passed in the
  recorded run05 evidence. Documentation acceptance does not imply new test execution.
- Run05 result JSON, source hashes, shared-role before/after snapshots, logs and
  prior runs remain in `docs/decisions/evidence/`. Before/after source snapshots
  match 115 entries; shared-role attribute snapshots match. At acceptance, all 114
  present manifest files match; one generated diagnostic results.json is already
  absent, as noted in the report. Do not claim every historical generated file is present.
- Real-device input/palm rejection, real IME, cross-browser behavior, HTTPS trust
  and dense-frame consistency remain outstanding validation, not demonstrated
  capabilities or production-readiness claims. Other recorded limitations remain.

## Five logical commit groups

These are selective boundaries, not instructions to stage entire mixed files.
The shared ink-core implementation is already committed in `dd11088` and has no
remaining source diff. Do not recommit it. No external dependency change is proposed.
Commit review found that `npm ci --dry-run` failed because the new custom-board
workspace lacked lockfile metadata. The custom-board group therefore includes only
its two local workspace records in `package-lock.json`; all existing lock entries
and external versions remain unchanged. The corrected dry run passed.

### 1. PostgreSQL migration, review guard and isolated test execution

Proposed title: `feat(postgres): validate migrations and isolate role tests (INV-18, T14)`

- `packages/postgres/src/migrate.ts`
- `packages/postgres/migrations/002_review_status_guard.sql`
- `tests/integration/global-setup.ts`
- `tests/integration/harness.ts`, including its LF conversion
- `tests/integration/knowledge.test.ts`
- `tests/integration/migrate.test.ts`
- `tests/integration/role-config.ts`
- `tests/integration/role-config.test.ts`
- `scripts/test-postgres-isolated.js`
- `README.md`: pre-provisioned-role validation and disposable PostgreSQL runner setup
- `package.json`: **only** the `test:isolated` script hunk
- `AGENTS.md`: **only** the append-only migration convention hunk

This group includes the approved migration 002/history tracking and the protection
against shared-role mutation. The review guard remains consistency enforcement
under a trusted operation service; it is not independent authentication.

### 2. Shared browser contracts and controlled test-server lifecycle

Proposed title: `test(browser): stabilize ink contracts and prototype servers (WB-01, WB-04)`

- `tests/browser/idb-contract.ts`
- `tests/browser/ink-contract.ts`
- `tests/browser/perf-cases.ts`
- `tests/browser/playwright.config.ts`
- `tests/browser/serve.js`
- `README.md`: **only** the Playwright test-server lifecycle paragraph

Includes bounded condition polling, coalesced fault/backpressure test infrastructure,
failure diagnostics, explicit ports, and watcher/HMR isolation for test servers.
The active-path 100 ms assertion stays in place; the full-refresh baseline stays
separate. Historical failures remain evidence, not silently passing reruns.

### 3. Excalidraw comparison adapter and projection-repair tests

Proposed title: `fix(excalidraw): port ink views and scope projection repair (INV-2, WB-10)`

- `prototypes/excalidraw/package.json`: dev-command port wiring only
- `prototypes/excalidraw/src/adapter.ts`
- `prototypes/excalidraw/src/cards.ts`
- `prototypes/excalidraw/src/dev-hook.ts`
- `prototypes/excalidraw/src/env.d.ts`
- `prototypes/excalidraw/src/main.tsx`
- `prototypes/excalidraw/src/pinch.ts`
- `prototypes/excalidraw/src/seed.ts`
- `prototypes/excalidraw/src/styles.css`
- `prototypes/excalidraw/vite.config.ts`
- `tests/browser/excalidraw.spec.ts`

Retain Excalidraw as the unselected comparison artifact. Describe reconciliation
as selected-field comparison with a version-stamp fast path, not unconditional
full-field protection. No further performance optimization or package upgrade.

### 4. Selected custom hybrid-board prototype

Proposed title: `feat(custom-board): add hybrid prototype and recovery tests (INV-2, WB-09..13)`

- `prototypes/custom-board/index.html`
- `prototypes/custom-board/package.json`
- `prototypes/custom-board/tsconfig.json`
- `prototypes/custom-board/vite.config.ts`
- `prototypes/custom-board/src/{camera,cardview,controller,dev-hook,editor,gestures,grid,ink-layer,layers,main,scene,seed,undo}.ts`
- `prototypes/custom-board/src/env.d.ts`
- `prototypes/custom-board/src/styles.css`
- `tests/browser/custom-board.spec.ts`, including accepted/refused-point backpressure coverage
- `package.json`: **only** the custom-board `typecheck` script hunk
- `package-lock.json`: **only** the custom-board workspace record and local link

This is the selected Phase 0 prototype, not a claim of complete product interaction,
hardware-input validation, production accessibility or implemented Yjs sync.

### 5. User acceptance, comparison and immutable run evidence

Proposed title: `docs(phase0): record selected-B acceptance and comparison limits (D5, WB-04)`

- `.agents/STATE.md`
- `.gitattributes`: evidence-only `-text` rule to preserve raw run bytes
- `AGENTS.md`: **only** the factual Phase 0 workspaces-description hunk
- `docs/cboard.research.md`: **only** the existing D5 decision-row change
- `docs/decisions/canvas.md`
- `docs/decisions/pen-test-protocol.md`
- `docs/decisions/phase0-commit-plan.md`
- `docs/decisions/evidence/`: all retained original performance, diagnostic and
  closeout run directories, including run05 results, source hashes and unchanged
  shared-role snapshots. Keep failures and reruns under their original run IDs.

The only acceptance annotation to existing final-run reporting is its `closeout.md`;
raw result JSON, source snapshots, role snapshots, logs and earlier reports stay
unchanged. Evidence records execution history; the user's acceptance records the
scope decision. Neither is a substitute for the other.

## Boundary and verification notes before any authorized staging

- `package.json`, `README.md` and `AGENTS.md` require selective hunks as specified;
  do not stage whole mixed files for convenience.
- Pre-existing local assistant settings, hook scripts, agent-definition edits and
  their unrelated handoff material are excluded. Preserve them in the working tree.
- Groups 2–4 are an integrated browser/prototype change set. Before committing,
  check their prerequisite interfaces and choose atomic boundaries/order that keep
  each committed state verifiable; this proposal does not claim intermediate states
  have already been tested. Combine a dependency-required hunk if needed and show
  any changed boundary before staging.
- Verify each proposed file/hunk against the then-current diff, including untracked
  files. No files have been staged as part of this proposal.
- No source changes or application-suite reruns are required to record this accepted
  closeout. The final run remains 93 browser passes and one explicitly accepted
  comparison failure; do not change a test to manufacture an all-green result.
- Selective staging and all five commits are explicitly authorized. Do not push or start Phase 1.
