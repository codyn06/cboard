# Continued Phase 0 closeout — 2026-10-27

D5 remains B. **The user accepted the Phase 0 foundations/prototype gate as satisfied
for the selected custom-board implementation on 2026-10-27.** This is scoped Phase 0
acceptance, not a product-readiness claim. No staging, commit, push, dependency change
or shared-role mutation. Branch remains
`feat/phase0-contract-review`, HEAD `2a7ca4cbefd3d89b1c0ac399051d287c641ad93f`.
Original work and unrelated local tooling edits are preserved.

## User acceptance and unchanged evidence

The user explicitly accepted the **149.1 ms >100 ms Excalidraw failure** as a documented
limitation of the unselected comparison prototype. It remains failed: the final full
browser run is **93 passed /1 failed** (exit 1), including **custom-board 51 passed**.
The threshold is unchanged, no failure is hidden, and no further Phase 0 Excalidraw
optimization is required. Integration results remain **119 integration +15 unit passed**.

All original failures, passing reruns, result JSON, source-hash snapshots and shared-role
attribute snapshots remain preserved. The acceptance update changes documentation only;
it does not represent new suite execution. Before/after run05 source hashes match all
115 recorded files, and the shared-role attribute snapshots are unchanged.
Acceptance-time inspection also matched all 114 currently present manifest files.
The remaining entry is generated diagnostic output at
`tests/browser/docs/decisions/evidence/d5-dense-diagnosis-2026-10-27-run03/results.json`,
which was already absent at inspection. No source mismatch was found; do not confuse
historical manifest equality with availability of every generated output today.
The original manifests and all currently retained raw evidence are unchanged.

Real-device input/palm rejection, real IME, cross-browser behavior, device HTTPS trust
and dense-frame consistency remain outstanding validation. Neither this acceptance nor
the synthetic test results establishes those capabilities or production readiness.
Other coverage limitations listed below also remain. Phase 1 implementation has not
started. Staging, committing and pushing are not authorized.

## Changes and demonstrated causes

- **Dense navigation:** the original run01 had an execution-context-destroyed error
  but no trace or console/navigation recording. Its exact historical cause cannot
  be recovered. A controlled experiment reproduced that exact error by sending an
  owned Vite server's full-reload message during a pending evaluation. Disabling
  watching/HMR prevented the same interruption. Playwright now uses a dedicated
  Vite helper with both disabled; normal development behavior is unchanged. Future
  failures retain lightweight traces and navigation/console/page-error/crash logs.
  Final suites had no navigation failure. Details:
  `../d5-dense-diagnosis-2026-10-27-run01/diagnosis.md` and `hmr-experiment.json`.
- **Backpressure timeout:** instrumented original workload advanced continuously:
  10k points at 4.5 s, 20k at 9.9 s, 30k at 18.8 s, 40k at 31.3 s, 50k at
  47.7 s; the original test passed in 53.9 s. Capture's repeated full-stroke redraw
  explains growing dispatch cost; no retry/persistence deadlock was demonstrated.
  The test now sends 100 coalesced samples per move with the same 50,000 accepted
  samples, coordinates/order and hard budget. Every refusal, exact stored-point
  equality, contiguous-chunk/no-duplicate, retry and recovered-new-stroke assertion
  remains. Targeted revised run passed in 9.3 s, with the original 60 s timeout.
- **Integration:** normal setup now validates pre-provisioned migrator/runtime role
  attributes, memberships and direct login identity without any role DDL or password
  changes. It creates and cleans up only a random database. Eleven new validation
  cases cover missing/unsafe roles and no repair. A separate `test:isolated` runner
  initializes a fresh local PostgreSQL instance, verifies its data directory before
  role provisioning, supplies explicit isolated login URLs, and stops/removes only
  its own instance. No role-mutation tests may use the shared cluster. README
  documents both paths. Existing PostgreSQL 17 binaries sufficed.
- **Windows infrastructure:** sandbox launch failed on restricted-token creation;
  unsandboxed execution works. File-backed pg_ctl output fixes inherited-pipe startup
  waiting. Browser runner teardown hangs in the restricted sandbox, but unsandboxed
  tests close their own servers and exit normally. No user server was stopped.

## Actual checks and chronological results

Diagnostic evidence is retained, never overwritten:

| Run/directory | Result |
| --- | --- |
| Original closeout run01/run02 | Retained navigation failure and original backpressure timeout |
| run03-diagnostic | Original backpressure 1 passed, 53.9 s; sandbox teardown interrupted |
| run03-coalesced | Server path launch failure before tests, retained |
| run03-coalesced-rerun | Revised backpressure 1 passed, 9.3 s; sandbox teardown interrupted |
| d5-dense-diagnosis…run01 | Targeted dense passed; controlled reload experiment reproduced navigation error |
| d5-dense-diagnosis…run02 | Dense active save **149.6 ms >100 ms**, failed assertion; no navigation failure |
| d5-dense-diagnosis…run03 | Escalated lifecycle test passed, normal exit 0 |
| run03-postgres | Sandbox launch errors and startup-pipe failure retained; corrected isolated rerun **134 passed**, exit 0 |
| run04-final | Isolated tests **134 passed**, browser **94 passed** (43 Excalidraw, 51 custom), normal exits 0 |
| run04 follow-up checks | Format found new role-test formatting; lint/typecheck/builds passed. Formatting corrected, then both suites repeated |
| **run05-final (this directory)** | Isolated **119 integration +15 unit passed**, exit 0; browser **93 passed /1 failed**, exit 1: Excalidraw dense active save **149.1 ms >100 ms**. Excalidraw 42 pass/1 fail; custom-board 51 pass. No skipped tests or retries |

Both run04 and run05 ran integration then the complete browser suite sequentially,
without builds or edits between them. Before/after SHA-256 snapshots match all
115 source/config/script files in each run. Shared PostgreSQL role attribute
snapshots also match. Both browser commands produced normal complete JSON reports;
there was no interruption or teardown hang. Ports were 5284/5285, strict binding,
one worker, Chromium headless, 1280x800, DPR 1.

After run05: `npm run format:check`, `npm run lint`, `npm run typecheck`, both
workspace production builds and `git diff --check` passed. Logs are alongside
this report. Graphify AST update completed; optional SQL extractor unavailable,
SQL was audited directly. harness.ts remains LF. No assertions, timeouts or the
100 ms threshold were relaxed.

Production asset scan after run05 found no prototype test-hook/fault-injection
markers. Emitted JS/CSS totals: Excalidraw 7,956,805 raw /2,590,823 gzip bytes;
custom 68,292 raw /22,744 gzip bytes. Gzip is summed per file; fonts/copied public
assets excluded. Per-file sizes and marker scans are in `bundle-scan.json`.

## Remaining automated failure — separate from device limitations

The latest full suite fails its dense Excalidraw save-latency assertion. Trace,
error context and browser-lifecycle JSON are retained under `test-results/`;
lifecycle shows only initial navigation and Vite connection, no reload/page error.
Incremental buffer-wait max was 76.3 ms and store-write max 82.5 ms (separate
distributions; do not add their maxima). This does not identify the cause of the
149.1 ms sample. The preceding full run passed at 88.1 ms; diagnostic run02 failed
at 149.6 ms and historical handoff records 130.9 ms. These are real performance
failures, not erased by passing reruns. Robust compliance remains unestablished.

Run05 measurements (all rows cite this run, milliseconds):

| Prototype/scenario | Active save max | Full-refresh diagnostic save max |
| --- | ---: | ---: |
| Excalidraw offscreen | 71.1 | 952.9 |
| Excalidraw dense | **149.1 (fail)** | 1429.9 |
| Custom offscreen | 54.9 | 1047.2 |
| Custom dense | 93.4 | 1224.1 |

The original full-refresh baseline stays separate and ungated. Dense 60 fps is not
demonstrated. Source-byte context, timestamps, results, perf JSON and failure traces
are archived under distinct run identifiers outside disposable test-results.

## Audit and review

Read-only final audit of changed test infrastructure, role validation, isolation
runner and backpressure assertions found no invariant violations. INV-2 remains
stored-ink immutability; projection repair still skips a verified unchanged version
stamp. DB review guard remains consistency enforcement under a trusted service.

Separate unverified product/device coverage: partially durable backpressure, real
pens and hardware palm rejection, real IME, Safari/Firefox, device HTTPS trust,
real clipboard paste and Excalidraw Mermaid entry. Synthetic input-to-frame is a
proxy, not pen-to-photon latency. Advisories stay dated/version-scoped with unknown
reachability preserved. These limitations do not explain away the automated failure.

The final proposed commit groups and selective file boundaries are in
[`phase0-commit-plan.md`](../../phase0-commit-plan.md). The older run01 proposal is
retained as historical evidence. ink-core implementation dd11088 is already committed;
there is no new ink-core diff. Preserve unrelated local edits.

The user has accepted the selected-B Phase 0 gate. The Excalidraw automated check
remains failed and is not reclassified as a device-only limitation. Commit grouping
still awaits approval; no staging, commit, push or Phase 1 work is authorized.
