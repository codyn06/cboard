# Final verification of the committed HEAD

HEAD `a028f6c` (`docs(evidence): record Phase 1 closeout evidence and await acceptance`) in the real
worktree, 2026-10-29, run once, sequentially, from a clean tree (`git status --short` printed nothing). Code is
identical to the verified `2a2600b`; `a9e4ee4..a028f6c` differ from `52e7f3c` by the Phase 1 commits only.
Logs: `final-verification/` (sanitized). Browser perf JSON: `perf/final_head/`.

| Command | Exit | Result |
| --- | --- | --- |
| `git status --short` | 0 | empty (clean) |
| `npx tsc -b` | 0 | no output |
| `npm run typecheck` | 0 | pass |
| `npm run format:check` | 0 | pass |
| `npx eslint .` | 0 | no output |
| `npm ci --dry-run` | 0 | pass |
| `npx vitest run --project unit` | 0 | 11 files, 313/313 passed |
| `npm run test:isolated` (PostgreSQL 17, disposable) | 0 | 35 files, 610/610 passed; no unhandled errors |
| `CBOARD_PORT_A=5391 CBOARD_PORT_B=5392 npm run test:browser` | 1 | 107 passed, 1 failed |

Browser failure (not rerun, retained as is): `[custom-board] PERF_dense_2000_objects`,
`expect(received).toBeLessThanOrEqual(expected)`, Expected <= 100, Received 144.60000000149012 (incremental
durable-save maximum; 9 flushes, p50 56.7 ms). This is acceptance exception 1 in `README.md` (section 6): the
unchanged 100 ms gate fails intermittently on both the baseline and the current tree. Everything else passed in
that run, including the Excalidraw dense case (96.8 ms, which does not replace its earlier failures), the
`ink-recovery` project (the offline contract cases) and all 7 `web` evidence cases including the ink
recovery test from the unreproduced-flake section.

## Historical versus latest

| | Historical (scratch validation, before the teardown fix) | Latest |
| --- | --- | --- |
| Unit | 313/313 at snapshots 7 and 8 | 313/313 at HEAD |
| Isolated | 610/610 at snapshots 7 and 8; snapshot 6 first run exit 1 (teardown 57P01) | 610/610, exit 0 |
| Browser | snapshot 5: 50 passed, 1 failed (PERF 208 ms); snapshot 6: 58 passed; snapshot 7 `web`: 7 passed | 107 passed, 1 failed (PERF 144.6 ms) |
