# cboard shared state
Updated: 2026-11-01 by Claude · Branch: feat/phase2-grounded-qa (base origin/main b993978) · Phase 2 = grounded project Q&A, Checkpoint A IN PROGRESS (deterministic stub only). Phase 1 and Phase 0 notes follow unchanged.

## Phase 2 (grounded project Q&A)
**Product clarification (owner, 2026-11-01).** There are two agent interactions:
- built-in read-only project Q&A;
- external agents through MCP, which contribute only through authorized domain operations.

The research-job plan (`~/.claude/plans/pasted-content-id-67fd-move-on-robust-emerson.md`) and its Checkpoint A authorization are SUPERSEDED. Do not implement them.
**STOPPED by the owner on 2026-11-01 ("stop all work and save it"). Nothing is in progress.** Saved:
- worktree `C:\wt\p2qa\checkpoint-a`, branch `wf/p2qa/checkpoint-a`:
  - `39339d1`: Q&A contracts and READ ONLY transaction option;
  - `8bfb7b7`: WIP `packages/qa` and partial QA tests. Unverified; last known state: tsc passed, lint/format/tests not run.
- uncommitted spec corrections in the main checkout (`docs/cboard_prd.md`, `docs/cboard.research.md`, `docs/invariants.md`). They need `ALLOW_SPEC_EDIT=1` to commit. A backup patch is at `~/.claude/plans/phase2-spec-corrections.patch`.

Resume only on the owner's instruction.
Previously authorized: Q&A Checkpoint A only, with the deterministic stub provider. Plan: `~/.claude/plans/phase2-grounded-qa.md`. Stop for review before Checkpoint B.
NOT authorized:
- SDK install;
- external model calls;
- schema changes;
- the API route and web UI (Checkpoint B);
- MCP writes and standing grants (deferred until an explicit decision);
- research jobs and Auto.

No push, PR or merge.
Preserved superseded work:
- branch `wip/phase2-research-jobs`, commit `7daac7b`: partial research-job contracts. Verified: tsc fails with 2 unregistered-op errors, eslint passes, 5 files are unformatted. Not for merge.
- branch `feat/phase2-checkpoint-a`, commit `de8712e`: an obsolete STATE authorization commit.

SDK verified 2026-11-01, NOT installed:
- `@anthropic-ai/sdk` 1.3.0, the npm `latest` dist-tag, published 2026-10-23T23:31:47Z, from repo anthropics/anthropic-sdk-typescript (Apache-2.0).
- Default model `claude-sonnet-5-5` (valid current ID, per the claude-api skill model table cached 2026-10-06).

Docs corrected 2026-11-01:
- PRD agent section clarification, MVP agents row and MCP release line;
- research.md INV-29: the retrieval plan is an audit record, not a domain write;
- invariants.md: Phase 2 implications.

Environment: `npm ci` was run 2026-11-01 because node_modules predated Phase 1 dependencies. It used the committed lockfile and added no new dependencies.

## Phase 1 (human evidence loop)
**A0 (shared contracts and migration 003) is COMPLETE and user-accepted.** Local commits, not pushed: e54fc85 contracts/submitAsHuman/SealStroke; c2706dc migration 003 + preflight; 23be9f7 expected-revision enforcement. Per-commit isolated verification (unit 135/135; PostgreSQL 279, 294, 298 tests; format/lint/typecheck pass) and inherited-vs-rerun evidence: `.agents/handoff/phase1-a0.md`.
**Phase 1 status: accepted with documented exceptions (user, 2026-10-29).** Not MVP completion and not production readiness. The dependent slices are committed locally on this branch (`a9e4ee4..2a2600b`, then evidence/acceptance docs). Not pushed. Sanitized evidence and the acceptance decision: `docs/decisions/evidence/phase1-closeout-2026-10-29/` (README section 6, `final-verification.md`). The performance requirement is NOT marked passed.
Recorded results: unit 313/313; integration 610/610; browser 107 passed, 1 failed (custom-board PERF_dense_2000_objects 144.6 ms vs the unchanged 100 ms threshold). Consistent sub-100 ms performance is not demonstrated; no Phase 1 regression established (baseline 52e7f3c also fails intermittently).
**Accepted exceptions:**
1. Intermittent custom-board durable-save latency above the unchanged 100 ms gate.
2. Teardown fix (`dropDatabaseAfterClose`) implemented with limited evidence of effectiveness (1/900 before, 0/900 after; not statistically demonstrated).
3. The original web ink flake (`Expected 2 / Received 1`, stack not preserved) remains unreproduced; persistence wait and diagnostics added, 20/20 pass afterwards.
4. Outstanding real-device, palm rejection, IME, cross-browser, HTTPS-trust and dense-frame validation.
5. Manual development setup was not exercised.
Retained limits: dev-only signed-cookie auth; raw source content retention unresolved (retained as stored); Excalidraw comparison failure unchanged and separate.
**Phase 1 scope decision (user, 2026-10-29):** cards, frames and connectors are DEFERRED from this human evidence-loop milestone. Their MVP requirements (WB-05, WB-10, WB-11, WB-09 formalization) remain outstanding and stay on the roadmap. Do not add them in this milestone, and do not describe the overall MVP as complete.
Open performance note: the custom-board PERF_dense_2000_objects 100 ms gate fails intermittently at the accepted baseline 52e7f3c and at the current tree (single-flush stall); the threshold is unchanged and gate evaluation awaits a user decision. Excalidraw's failure is documented separately.
Known limits: TS/SQL identity normalizers differ on dot segments, backslashes, shorthand IPv4, percent-escaped hosts (dedup limitation). Phase 0 device/IME/browser/HTTPS/dense-frame validation remains outstanding.

## Phase
Phase 0, weeks 1–4: Operations, revisions, Cedar, canvas prototypes.
**Phase 0 foundations/prototype gate SATISFIED for B, explicitly accepted by the user on 2026-10-27.** D5 SELECTED: B (custom hybrid board). This acceptance covers the approved Phase 0 scope, not product readiness or unverified capabilities.
Tradeoff recorded: stronger ink ownership and measured performance vs greater product implementation cost. The Excalidraw prototype stays as a comparison artifact.

## Current status (2026-10-27, closeout)
Comparison: docs/decisions/canvas.md. Latest report: docs/decisions/evidence/d5-closeout-2026-10-27-run05-final/closeout.md. All original failures and reruns retained separately. Final commit proposal: docs/decisions/phase0-commit-plan.md.
- Final run05: 119 integration +15 unit passed in a fresh disposable PostgreSQL instance, exit 0. Browser 93 passed/1 failed, exit 1 (Excalidraw 42 pass/1 fail; custom-board 51 pass). Dense active save 149.1 ms exceeds unchanged 100 ms; no navigation error/backpressure timeout. Prior run04 passed all 134 +94 tests, normal exits; it does not erase run05. Historical before/after hash manifests match (115 entries).
- Normal integration setup validates pre-provisioned direct logins and role attributes/memberships without role DDL/password changes. test:isolated initializes, identifies, provisions, stops and removes only its fresh local instance. Shared-role attribute snapshots unchanged. Windows sandbox blocks launch/teardown; final suites ran unsandboxed normally.
- Controlled Vite full reload reproduced navigation error; test-only servers now disable watcher/HMR and retain failure trace/lifecycle diagnostics. Exact historical run01 cause remains unknown (no trace then). Normal dev commands unchanged.
- Backpressure original capture progressed to 50k points in 47.7 s (full test 53.9 s); coalesced dispatch retains all 50k samples and equality/no-duplicate/recovery assertions, targeted 9.3 s and full suites passed, same timeout. Partially durable chunks unverified.
- After run05: format/lint/typecheck/both production builds/diff check and Graphify update passed. harness.ts stays LF. Final changed-code audit found no invariant violations. Conditional projection repair and DB consistency-only boundary remain.
- Run05 active-save maxima: Excalidraw offscreen/dense 71.1/149.1 ms; custom offscreen/dense 54.9/93.4 ms. Diagnostic 149.6 ms and historical 130.9 ms failures retained. Robust 100 ms saves and dense 60 fps unestablished.
- User acceptance: Excalidraw's 149.1 ms >100 ms remains a failed automated check, accepted only as a limitation of the unselected comparison prototype; no further Phase 0 Excalidraw optimization required. The threshold is unchanged; the full suite is not labeled passing.
- Separate unverified coverage: real pens/devices/palm rejection, real IME, Safari/Firefox, device HTTPS trust, partially durable backpressure, real clipboard paste and Excalidraw Mermaid entry. These do not excuse the automated performance failure.
- Review guard (002) enforces consistency only; trusted operation service remains writer. No ad hoc runtime privilege revocation.
- Prior acceptance-only update: documentation only, without application-suite reruns in that prior turn. Run05 JSON and unchanged role snapshots inspected; 114 currently present manifest files matched their hashes. One generated diagnostic results.json recorded in the historical manifest was already absent; see the report. Historical manifests remain untouched.
- Commit-review checks (separate from run05): format/lint/typecheck, isolated 134 tests, Excalidraw-specific 16 browser tests, custom-board 51 browser tests, full browser 94 tests, and both production builds passed. npm ci dry-run first exposed missing custom-board lock metadata; two local workspace records corrected it, with no external dependency changes, and the dry-run passed. All 124 preserved evidence files match their starting hashes; JSON and trace archives validate.

## Approvals and open decisions
- Approved: npm workspaces and dependency set; TypeScript, local PostgreSQL, Cedar; Yjs deferred; repo-root React 19.3.1 declaration.
- D1: application validators with structured repair reports. D4: conditional single-object updates, Serializable multi-object invariants, bounded 40001 retries. D9: local PostgreSQL only.
- D5: SELECTED B (user, 2026-10-27). tldraw excluded (952b882).
- Migration 002 + schema_migrations are within the approved plan. Untracked tooling (.claude/settings.json, .claude/hooks/graphify-*.sh) is not part of this closeout.
- CanonicalRef.pinned.revision stays optional in contracts; prototypes narrow by kind (revisioned kinds need a revision, immutable ones pinned by ID).

## Approved closeout commit scope
- Slice A: prototypes/excalidraw, shared tests/browser contracts and playwright.config.ts (ports via CBOARD_PORT_A/B). ink-core implementation is already committed in dd11088 and has no current diff.
- Slice B: prototypes/custom-board, tests/browser/custom-board.spec.ts.
- Slice C: packages/postgres (migrate.ts, migrations/002_review_status_guard.sql), tests/integration, isolated PostgreSQL runner/package script and README instructions.
- docs/decisions/canvas.md and pen-test-protocol.md updated (authorized).

## Known notes
- Preflight netstat observed listeners 5174/pid7904 and 5274/pid25072; neither was stopped. Process command-line inventory was denied; node process IDs are recorded in run01/context.json.
- Unverified: real pens/devices, hardware palm rejection, real IME, Safari/Firefox, device HTTPS trust.
- node-postgres warns pgpass password lookup is deprecated; plan: pass credentials via env instead (not trivial, not changed).
- Advisories/license: .agents/handoff/slice-d-findings.md (11 package entries, 8 unique GHSAs; katex reachability unknown).

## Next step
1. Phase 1 is accepted; nothing is in progress. Follow-up items are recorded (not started) in `docs/decisions/evidence/phase1-closeout-2026-10-29/README.md` section 6: gate evaluation/stall, teardown evidence and other FORCE-drop sites, ink-flake watch, device/browser validation, manual setup, auth and retention, deferred board features. Do not push. (Superseded 2026-11-01: see the Phase 2 grounded Q&A section.)
2. Keep cards/frames/connectors deferred (WB-05, WB-10, WB-11, WB-09 formalization outstanding) and real-device, IME, cross-browser, HTTPS-trust and dense-frame validation explicitly outstanding.

## Lookup
- Use spec-slice.sh for requirement IDs and invariant definitions, including docs/invariants.md.
