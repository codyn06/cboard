# Proposed commit boundaries — nothing staged

Against HEAD `2a7ca4c`; use selective hunks where noted. The committed ink-core
implementation (`dd11088`) has no current diff and must not be recommitted.

1. `docs(canvas): record D5 B and scope comparison evidence (INV-2, WB-04)`:
   canvas.md, pen-test-protocol.md, original and closeout evidence, and the existing
   D5-only research decision row. STATE closeout summary can accompany this group.
2. `test(browser): share ink contracts and configure prototype ports (WB-01, WB-04)`:
   tests/browser/{idb-contract,ink-contract,perf-cases,playwright.config}.ts.
   Keep this independent of framework-specific specs.
3. `feat(custom-board): add hybrid comparison prototype (INV-2, WB-09..13)`:
   prototypes/custom-board/**, tests/browser/custom-board.spec.ts, and only the
   root package.json custom-board typecheck hunk. No lockfile/dependency change.
4. `fix(excalidraw): port ink adapter and repair projections (INV-2, WB-10)`:
   modified Excalidraw package/source/style/Vite files, new cards/dev-hook/pinch/seed
   files, and tests/browser/excalidraw.spec.ts. Document stamp-skip scope accurately.
5. `feat(postgres): fail closed on migrations and guard review consistency (INV-18)`:
   packages/postgres/src/migrate.ts, migration 002, integration harness/setup/tests,
   and only AGENTS.md's append-only migration convention hunk. Current integration
   execution is blocked; do not present historical results as validating this diff.

Preserve and exclude unrelated existing edits: Graphify instructions/hooks/settings,
agent definitions, graphify-repair handoff, and AGENTS.md Graphify/setup-status hunks.
Do not include whole mixed files just for convenience. No staging, commit or push
has been performed. Final grouping remains subject to user review.
