# Phase 0 closeout results, 2026-10-27

Historical report: superseded by the [continued closeout report](../d5-closeout-2026-10-27-run05-final/closeout.md).
Original failures and evidence below remain retained.

D5 remains B. Phase 0 is incomplete, pending user review and unresolved checks.
Nothing staged, committed or pushed. Expected branch and full HEAD verified:
`feat/phase0-contract-review`, `2a7ca4cbefd3d89b1c0ac399051d287c641ad93f`.
Existing tracked/untracked changes were preserved; unrelated tooling is excluded
from proposed commit groups. ink-core has no current diff; dd11088 already contains it.

## Verification

Logs below are in `d5-closeout-2026-10-27-run01` unless specified.

| Command/check | Actual result |
| --- | --- |
| `npm run format:check` | Passed, exit 0 (`format.log`) |
| `npm run lint` | Passed, exit 0 (`lint.log`) |
| `npm run typecheck` | Passed, exit 0 (`typecheck.log`) |
| `npm test` | Exit 1 during setup: admin URL absent; no DB connection (`test.log`) |
| `npx vitest run --project unit` | 15 passed, 1 file, exit 0 (`unit.log`) |
| `npx playwright test -c tests/browser/playwright.config.ts --list` | Exit 0, 94 discovered; discovery is not execution (`discovery.log`) |
| `npm run test:browser`, run01 | 42 Excalidraw pass/1 fail; 51 custom-board pass, from result lines |
| `npm run test:browser`, run02 | 43 Excalidraw pass; 50 custom-board pass/1 fail, from result lines |
| `npm run build -w @cboard/proto-excalidraw` | Passed, exit 0; upstream directive and chunk-size warnings retained in log |
| `npm run build -w @cboard/proto-custom-board` | Passed, exit 0 |
| `git diff --check` | Passed |
| Adapter comment correction, Prettier | Passed (`final-adapter-format.log`) |
| `graphify update . --no-cluster` | Completed; SQL extractor unavailable, SQL audited directly |

No normal browser reporter summary was emitted: both commands remained open after
their last test result and were interrupted via their own execution session. Counts
above are parsed result lines, not claims of a successful command exit. All 94 tests
emitted results in each run. No user server or other process was killed.

Run01 dense Excalidraw failed with `page.evaluate: Execution context was destroyed,
most likely because of a navigation`. No dense JSON was produced. Builds and a
source-comment edit overlapped the run; those activities could affect Vite, but
causation is unproven. Run02 repeated the complete suite without builds or source
edits: dense Excalidraw passed, but custom-board BACKPRESSURE_midstroke exceeded its
60-second timeout in page.evaluate. That test passed in 58.1 seconds in run01.
No timeout or requirement threshold was relaxed, and neither failure is erased.

The handoff separately reports a prior full Excalidraw run: 42 pass/1 fail,
130.9 ms dense active save against 100 ms; a subsequent two-test performance rerun
passed. Those are user-supplied historical results without raw artifacts here.

Integration remains unverified on this tree. After the failed npm test attempt,
a read-only connection as postgres succeeded with the existing pgpass file.
No password was displayed or changed. The remaining blocker is
`tests/integration/global-setup.ts`: it ALTERs existing shared role attributes
and passwords, contrary to the user's execution constraint. It was not rerun.
Preserving direct least-privilege login tests needs provisioned role credentials
and read-only validation, or a separately authorized fixture change.

## Performance and bundles

Every row below identifies its run. Active incremental save threshold stays 100 ms;
full refresh is a separate diagnostic baseline. Values rounded to 0.1 ms.

| Evidence run | Prototype/scenario | Active save max ms | Full refresh save max ms |
| --- | --- | ---: | ---: |
| run01 | Excalidraw offscreen | 72.6 | 660.6 |
| run01 | Excalidraw dense | unavailable (navigation failure) | unavailable |
| run01 | Custom offscreen | 69.6 | 891.0 |
| run01 | Custom dense | 66.9 | 875.2 |
| run02 | Excalidraw offscreen | 64.3 | 951.8 |
| run02 | Excalidraw dense | 84.3 | 1249.6 |
| run02 | Custom offscreen | 57.1 | 1042.6 |
| run02 | Custom dense | 79.1 | 1121.3 |

Run02 dense frame p95: Excalidraw 533.3 ms; custom 33.4 ms. Consistent 60 fps is
not demonstrated. One headless Chromium host, 1280x800, DPR 1, synthetic input.
Input-to-frame is a proxy, not pen-to-photon latency. The prior threshold failure
means the 100 ms requirement is not robustly established across runs.

Production emitted JS/CSS totals (sum of per-file gzip, excludes copied public
assets/fonts): Excalidraw 7,956,805 raw / 2,590,823 gzip bytes (165 files);
custom 68,292 raw / 22,744 gzip bytes (2 files). Per-file sizes are in
`bundle-scan.json`; build logs also contain Vite raw/gzip sizes. No emitted asset
matched __inkTest, __excalidrawTest, __board, injected fault, failAppends, or
FaultyChunkStore. Source DEV guards and bundle scan support exclusion of prototype
test hooks/fault injection. This does not claim Excalidraw's library has no internal
development-related strings.

## Audit, documentation and remaining limits

Audit: no invariant violations found in reviewed combined diff and relevant
untracked application files. See `audit.md` for scope and four retained risks.
Comparison documentation now lists selected compared fields and exclusions,
including lastCommittedPoint; discloses version/versionNonce skip; separates
projection repair from immutable storage; labels historical evidence. Input-proxy
entry ordering is proven from call/append order: full rectangle, then incremental O,
with timing-attribution limitations retained. Adapter authority comments corrected.

Still unverified: partially durable backpressure, real pens/devices and hardware
palm rejection, real IME, Safari/Firefox, device HTTPS trust (custom not tested with
a certificate), real clipboard paste and Excalidraw Mermaid entry point. Advisory
conclusions remain dated/version-scoped; unresolved reachability remains unknown.
Backpressure execution is not reliable across these two runs. No new features,
architecture, dependencies, role privilege changes or threshold changes were added.

Evidence: original `d5-perf-2026-10-27` retained; run01 and run02 have separate logs,
performance JSON and failure snapshots outside disposable test-results. Context
records timestamps/configuration, HEAD, dirty-tree patch and source hashes.
See `commit-groups.md` for five selective proposed groups. STATE replaces stale
passing claims and keeps Phase 0 pending user review.
