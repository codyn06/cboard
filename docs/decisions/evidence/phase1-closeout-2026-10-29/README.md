# Phase 1 closeout evidence (2026-10-29)

Scope: the Phase 1 human evidence loop (sources, ingestion, API, ink journal and sync, web client,
AssessRelationship) as committed on `feat/phase1-evidence-loop`. This record is sanitized: absolute
home paths are replaced with `<repo>`, `<scratch>`, `<scratch-worktree>` and `<base-worktree>`; no traces,
zip archives, credentials or e-mail addresses are included. Raw outputs below are verbatim apart from that
path substitution (`.gitattributes` keeps this directory byte-exact).

Decision (user, 2026-10-29): Phase 1 accepted with documented exceptions (section 6). This is not MVP
completion or production readiness. Nothing here marks the 100 ms performance gate passed: it still fails
intermittently.

## 1. Commits and verification

Commit range on top of the accepted baseline `52e7f3c`: `a9e4ee4..2a2600b` (nine commits, in order:
`a9e4ee4` teardown fix, `f168fbd` workspace scaffold, `7c4d89f` AssessRelationship, `b04e28e` receipt-replay
membership, `4e82f36` ingest and API, `32c668b` ink, `31d2612` browser runner, `616e29e` web, `2a2600b` state).
The final tree of that range equals the working tree that was verified and measured (checked: zero
differences, 137 paths). Later documentation commits add only this directory and `.agents/STATE.md`.

Final verification of the committed HEAD is in `final-verification.md` and `final-verification/` (added in the
follow-up commit that records it). Everything below is historical and is kept separate from it.

### Historical: per-commit validation in a scratch worktree (before the teardown fix)

Each cumulative snapshot was built in a scratch worktree from the source tree, with `tsc -b`, `prettier --check .`,
`eslint .`, `npm ci --dry-run`, unit and the full `npm run test:isolated` run sequentially.

| Snapshot | Unit | Isolated (PostgreSQL 17, disposable) | Notes |
| --- | --- | --- | --- |
| 1 scaffold | 135/135 | 298/298 (16 files) | |
| 2 AssessRelationship | 135/135 | 316/316 (17) | |
| 3 receipt-replay | 135/135 | 320/320 (18) | |
| 4 ingest and API | 259/259 | 531/531 (29) | clean-dist typecheck passed |
| 5 ink | 290/290 | 587/587 (34) | browser custom-board project: 50 passed, 1 failed (PERF_dense_2000_objects, 208 ms) |
| 6 browser runner | 290/290 | 587/587 on rerun; first run exit 1 (see section 3) | browser `ink-recovery` + `custom-board`: 58 passed |
| 7 web | 313/313 | 610/610 (35) | `--project=web`: 7 passed; `build:web` passed |
| 8 state | 313/313 | 610/610 (35) | |

### Latest: revalidation after the teardown fix (scratch worktree, same method)

| Snapshot | tsc -b | prettier | eslint | npm ci --dry-run | Unit | Isolated |
| --- | --- | --- | --- | --- | --- | --- |
| 0 teardown fix only | pass | pass | pass | pass | 135/135 | 298/298 (16 files) |
| 2 (affected: harness) | pass | pass | pass | pass | 135/135 | 316/316 (17 files) |
| 4 (affected: mig003) | pass | pass | pass | pass | 259/259 | 531/531 (29 files) |

Snapshots 1, 3 and 5 to 8 differ from their validated forms only by inheriting the teardown helper; they were
not re-run individually. The final HEAD run is in `final-verification.md`.

## 2. Custom-board durable-save latency (100 ms gate)

Metric: the largest single `durable_save_ms` flush in the incremental phase of `PERF_dense_2000_objects`
(about 8 to 10 flushes per run), compared with the unchanged 100 ms threshold
(`tests/browser/perf-cases.ts`, `expect.soft(incremental.durable_save_ms.max).toBeLessThanOrEqual(100)`).

Sources: baseline = `52e7f3c` checked out unmodified in a separate worktree; current = `52e7f3c` plus the
working tree later committed as `a9e4ee4..2a2600b`. Same host (Intel Core Ultra 7 255HX, 20 cores, 31 GB, Windows
11, headless Chromium 156.0.8078.4). Runs `*_sel_N` were executed alternately (base, current) back to back;
`*_full` and `cur_2proj` were multi-project runs. Raw per-run files: `perf/<run>/` (`stdout.txt`,
`timestamp.txt`, `last-run.json`, `custom-board-dense.json`, `excalidraw-dense.json` where it ran). Timestamps
are local time on 2026-10-29.

| Run | Tree | Framework | Time | Flushes | Max flush (ms) | p50 (ms) | Gate |
| --- | --- | --- | --- | --- | --- | --- | --- |
| base_sel_1 | baseline 52e7f3c | custom-board | 20:00:50 | 8 | 67.8 | 65.8 | pass |
| cur_sel_1 | current | custom-board | 20:01:24 | 10 | 98.8 | 67.9 | pass |
| base_sel_2 | baseline | custom-board | 20:01:56 | 8 | 70.2 | 64.0 | pass |
| cur_sel_2 | current | custom-board | 20:02:18 | 8 | 151.9 | 62.8 | FAIL |
| base_sel_3 | baseline | custom-board | 20:02:41 | 9 | 152.1 | 66.0 | FAIL |
| cur_sel_3 | current | custom-board | 20:03:04 | 8 | 68.5 | 62.8 | pass |
| base_full | baseline | custom-board | 20:03:38 | 9 | 283.8 | 61.4 | FAIL |
| cur_2proj | current | custom-board | 20:08:32 | 8 | 71.3 | 63.3 | pass |
| cur_full | current | custom-board | 20:13:22 | 8 | 62.3 | 60.6 | pass |
| final_head | current, committed HEAD `a028f6c` (code identical) | custom-board | 21:51 (result file time) | 9 | 144.6 | 56.7 | FAIL |
| base_full | baseline | excalidraw | 20:03:38 | 9 | 140.2 | 57.6 | FAIL |
| cur_2proj | current | excalidraw | 20:08:32 | 9 | 118.9 | 59.5 | FAIL |
| cur_full | current | excalidraw | 20:13:22 | 9 | 145.2 | 60.1 | FAIL |
| final_head | current, committed HEAD `a028f6c` | excalidraw | 21:51 (result file time) | 8 | 96.8 | 54.4 | pass |

Custom-board: baseline 2 of 4 runs failed the gate; current 2 of 6 runs failed (the sixth is the final-verification run on the committed HEAD, 144.6 ms). Failure messages are verbatim in
the `stdout.txt` of `base_sel_3` (Received 152.10000000149012), `cur_sel_2` (Received 151.9) and `base_full`.
Even the passing current run `cur_sel_1` was 98.8 ms, 1.2 ms under the threshold.

Findings, stated exactly:

- Both the baseline and the current custom-board trees show intermittent gate failures.
- No Phase 1 regression has been established; the sample (4 baseline, 6 current) is too small to establish
  a difference in either direction.
- Consistent sub-100 ms performance has NOT been demonstrated.
- The 100 ms threshold is unchanged.
- Passing reruns do not replace failed evidence; every failure above is retained.
- Earlier history (run01 to run05 of the Phase 0 closeout, in `../d5-closeout-2026-10-27-run05-final/`) already
  recorded a single-flush stall at the accepted baseline.

Excalidraw comparison limitation (unchanged and separate): the Excalidraw dense case fails the same gate on the
baseline and the current tree (140.2, 118.9, 145.2 ms); the one later Excalidraw pass (96.8 ms in `final_head`) does not replace those failures. It is the unselected comparison prototype, accepted as a
limitation on 2026-10-27; no Phase 1 change touches it.

## 3. Teardown infrastructure failure

Original failure: `teardown/original-failure-s6-isolated-run1.log` (verbatim). In the scratch validation of
snapshot 6, the full `npm run test:isolated` run reported 34 files and 587 tests passed but exited non-zero with
"Errors 1 error": an uncaught `error: terminating connection due to administrator command` (SQLSTATE 57P01,
backend `cboard_migrator`) attributed to `tests/integration/mig003.test.ts`. The immediate rerun passed
(`teardown/s6-isolated-rerun-pass.log`, 587/587); it does not replace the failed run.

Root cause (mechanism): `Pool.end()` resolves once every client has sent its Terminate message, not once the
backend has exited. The `afterAll` then ran `DROP DATABASE ... WITH (FORCE)`, which can SIGTERM a backend that
is still closing; the client receives the server's FATAL 57P01 after `pg` has removed its error listener, and
Node reports it as an uncaught exception. No test assertion was involved.

Fix (commit `a9e4ee4`): `dropDatabaseAfterClose(server, name)` in `tests/integration/harness.ts` polls
`pg_stat_activity` (10 ms steps, 10 s deadline) until the database has no backends, then drops it; used in the
`afterAll` of `mig003.test.ts` and `migrate.test.ts`.

Reproduction rates, as logged (300 iterations of open pools, end, drop per block):

| Variant | Blocks | Iterations | Uncaught 57P01 | Log |
| --- | --- | --- | --- | --- |
| Original pattern (the "pool" label in the log is read as the unfixed teardown) | `repro-before.log` (1 block), `repro-compare.log` "pool" (2 blocks) | 900 | 1 | `teardown/repro-before.log`, `teardown/repro-compare.log` |
| With `dropDatabaseAfterClose` | `repro-compare.log` "fixed" (3 complete blocks) | 900 | 0 | `teardown/repro-compare.log` |

`repro-compare.log` ends with a fourth "fixed" header that has no result line; it is not counted. 1 in 900
before and 0 in 900 after is not statistically significant: the fix is supported by the mechanism above, not by
the rate. Integration runs after the fix: `teardown/before-1..3.log` (mig003 only, pre-fix, passed),
`teardown/after-1..3.log` (mig003 + migrate, 41/41 each) and `teardown/after-full.log` (full isolated suite,
35 files, 610/610).

## 4. Web ink flake (unreproduced)

Observed once during Phase 1 web work: the browser test `web evidence loop > ink: draw, sync over HTTP,
reload, recover from IndexedDB; offline work survives reload` failed with `Expected: 2` / `Received: 1`. The
stack and trace of that run were not preserved, so the exact assertion line is unknown. Hypothesis (unproven):
the test reloaded after the first chunk of the second stroke was durable but before its sealing chunk, which
the product contract allows to be lost (WB-04: a killed tab loses at most the last 100 ms).

Changes made in `tests/browser/web-evidence.spec.ts`: before the offline reload the test now polls the
IndexedDB journal until both heads are sealed `completed` (15 s timeout, with a message), and it attaches
`ink-state-before-offline-reload`, `ink-state-after-offline-reload` and `ink-state-after-sync` JSON snapshots
(browser journal heads plus server chunk and completed-stroke counts) on every run, so a future failure
separates incomplete persistence, incomplete loading and real loss.

Attempts to reproduce (all passed; raw: `flake/`):

| Attempt | Command shape | Result |
| --- | --- | --- |
| `repro.txt` | `--project=web -g "ink: draw" --repeat-each=10 --workers=1` | 10 passed (1.5 min) |
| `repro2.txt` | same command, second attempt (5.2 min; run conditions not recorded) | 10 passed |
| `repeat20.txt` | same, `--repeat-each=20` after the fix | 20 passed (1.8 min) |

The flake was not reproduced; this is not evidence that it is fixed. The failure is retained as unreproduced.

## 5. Limitations that remain

- Dev-only auth: the session/login path is a development mechanism; no production authentication, SSO or
  per-device credentials exist.
- Raw content retention: ingested source bytes and extracted text are retained as stored; there is no
  retention policy, redaction or deletion workflow yet.
- Excalidraw comparison limitation: see section 2; unchanged.
- Cards, frames and connectors are deferred from this milestone (user decision 2026-10-29); WB-05, WB-10, WB-11
  and WB-09 formalization remain outstanding. The overall MVP is not complete.
- Outstanding validation, none performed: real pens and devices, palm rejection, real IME, Safari and Firefox,
  device HTTPS trust, dense-frame (60 fps) consistency.
- Identity normalizers: TS and SQL implementations differ on dot segments, backslashes, shorthand IPv4 and
  percent-escaped hosts (dedup limitation).

## 6. Acceptance decision and exceptions

Decision (user, 2026-10-29): **Phase 1 accepted with documented exceptions.** The human evidence-loop
milestone is accepted. This does not mean MVP completion or production readiness, and it does not mark the
performance requirement passed.

Recorded results (head verification in `final-verification.md`): unit 313/313 passed; integration 610/610
passed; browser 107 passed, 1 failed. The failure is the selected custom-board `PERF_dense_2000_objects` at
144.6 ms against the unchanged 100 ms threshold. Consistent sub-100 ms performance is not demonstrated, and no
Phase 1 regression has been established (the baseline `52e7f3c` also fails intermittently, section 2).

Accepted exceptions:

1. Intermittent custom-board durable-save latency above the unchanged 100 ms gate (section 2).
2. Teardown infrastructure issue: the fix is implemented (`dropDatabaseAfterClose`) with limited evidence of
   effectiveness; the reproduction rate is not statistically demonstrated (section 3).
3. The original web ink flake remains unreproduced (section 4).
4. Outstanding real-device, palm rejection, IME, cross-browser, HTTPS-trust and dense-frame validation
   (section 5).
5. Manual development setup was not exercised.

Retained limitations: development-only authentication; unresolved raw-content retention; cards, frames and
connectors deferred (WB-05, WB-10, WB-11, WB-09 formalization remain MVP requirements). The accepted Excalidraw
comparison limitation is separate and unchanged.

### Follow-up items (recorded, not started)

1. Decide how the custom-board 100 ms durable-save gate is evaluated, or investigate the single-flush stall.
2. Strengthen the teardown evidence and check the other `DROP DATABASE ... WITH (FORCE)` sites
   (`tests/integration/global-setup.ts`, `tests/browser/ink-server.ts`, `tests/browser/web-server.ts`,
   `packages/postgres/src/migrate.ts`).
3. Watch for recurrence of the web ink flake; if it recurs, read the `after-sync` and `before-offline-reload`
   diagnostic attachments first.
4. Real-device, palm rejection, IME, cross-browser, HTTPS-trust and dense-frame validation.
5. Exercise and document the manual development setup (API with `devMintToken` and an `ingest` handler,
   provisioned workspaces and memberships, then the web client).
6. Replace development-only authentication; decide raw-content retention.
7. Cards, frames and connectors (WB-05, WB-10, WB-11, WB-09 formalization).
8. Any database-level backstop for `assessment_state` needs a concrete proposal first.
