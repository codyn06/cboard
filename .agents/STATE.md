# cboard shared state
Updated: 2026-10-26 (paused) by Claude Code · Branch: feat/phase0-contract-review

## Phase
Phase 0, weeks 1–4: Operations, revisions, Cedar, canvas prototypes.
Gate: invariant tests pass and the user chooses the canvas framework.

## Active work
- Checkpoint 3 (canvas prototypes) complete; awaiting user review and the D5 choice.
- Review artifact: docs/phase0-contracts.md (19 records, 15 operations).
- Requested spec edits: Phase 0 text in PRD; explicit definitions in docs/invariants.md.
- INV-1, INV-9, INV-16, INV-18, INV-21, INV-26 now have owner-supplied definitions.

## Approvals and open decisions
- Approved: npm workspaces and dependency set in checkpoint plan; TypeScript, local PostgreSQL, Cedar; Yjs deferred.
- D1: application validators behind an interface with structured repair reports approved.
- D4: conditional single-object updates, Serializable multi-object invariants, bounded 40001 retries approved.
- D5: two throwaway prototypes authorized; final framework selection remains open.
- D9: local PostgreSQL authorized; production deployment/tenancy unresolved.
- Other Decision Register items remain as recorded in research; no new choices made.
- Auto failures: ACCEPTED governance commit -> NEEDS_REVIEW with stable reasons, zero active-graph writes.
- Extra operations approved: CreateBoard, CreateFrame, AppendStrokeChunk, ApplyProposal.

## Verification
- npm registry confirms @cedar-policy/cedar-authorization@0.2.0 from official cedar-policy repository.
- npm registry confirms uuid@14.0.3; versioned upstream README documents v7().
- Passed: whitespace check, shell syntax, 8 exact-ID lookups, invariant range and TOC checks. No application tests exist yet.
- DatasetVersion remains outside the requested 19-record scope; its INV-1 persistence tests are explicitly deferred in the review proposal.

## Checkpoint 1 approved (2026-10-26) with changes
- Applied to docs/phase0-contracts.md: SUPERSEDED proposals, verified excerpt anchors with offsets, changes_requested judgment, AppendStrokeChunk as presentation effect outside Serializable, Manual apply human-only, Cedar evaluator behind AuthorizationEvaluator interface.
- Deferred: DatasetVersion persistence tests until ImportDataset exists.
- Early Phase 1 item (MVP must): source deduplication / identifier normalization (SRC-05, D2, T4).
- Phase 1 note: batch stroke chunks; per-chunk outbox events may be skipped.
- Next: scaffold + contracts, then persistence/authorization/operation-service; stop at checkpoint 2.

## Checkpoint 2 status (2026-10-26)
- Built: contracts, authorization (cedar-wasm 4.14.0 direct), postgres, operation-service (15 ops). Reviewed by the user.

## Checkpoint 2 review applied (2026-10-26)
- Q1 separate non-superuser logins: cboard_migrator owns the DB; cboard_runtime least privilege, TRUNCATE revoked, truncate triggers.
- Q2 transient outcomes (SERIALIZATION_RETRY_EXHAUSTED, infra errors) write no receipt (TRANSIENT_REASON_CODES).
- Q3 review_status human-only; system-written assessment_state set by ReviseClaim (T6 updated).
- Q4 Auto apply consumes grant operations_applied/commits; request/token/cost deferred to Phase 2 job runner.
- Q5 typed per-kind tables with deferred cross-kind FKs (packages/postgres/src/kinds.ts maps content).
- Q6 raw stroke points (pressure 0.5 kept); pressure_reported derived at seal; chunk points stored as json.
- Q7 every key/FK workspace-scoped; ISO_foreign_workspace_id_reuse test.
- New handoff code GRANT_REVISION_CHANGED (stale grant test). Cedar pin recorded. Superuser password now in pgpass + user env CBOARD_PG_ADMIN_URL.
- Invariant audit: findings fixed (b00a3ad). Open: no DB-level guard that review_status changes only with a Review row.

## Checkpoint 3 status (2026-10-26)
- Built prototypes/ink-core (capture, IndexedDB chunk store, recovery, cleanup layers, fixtures, InkSession + window.__ink hook) and thin adapters prototypes/tldraw (5.5.2) and prototypes/excalidraw (0.18.1).
- Comparison: docs/decisions/canvas.md. D5 OPEN; user chooses. Synthetic Chromium input only; no real pen observations yet.
- Tests: 67 integration + 7 unit (npm test), 23 browser (npm run test:browser; Chromium via Playwright). Format, lint, typecheck clean.
- Single React 19.3.1 pinned at root (excalidraw's jotai-scope had hoisted react 18).
- npm audit: 11 transitive advisories via @excalidraw/excalidraw (2 high, nanoid); fix would downgrade, not applied.
- Awaiting user review at checkpoint 3.

## Phase 0 gate work (2026-10-26), paused mid-session at the user's request
Plan: C:/Users/nguye/.claude/plans/pasted-content-id-5eb9-context-linear-castle.md (approved, incl. "Final approval corrections").
D5 stays OPEN: A = Excalidraw 0.18.1 + ink-core, B = custom hybrid board + ink-core. Gate NOT closed.
Done and committed:
- 952b882 tldraw removed (prototype, spec, dependency, lockfile). PRD row 380 and risk 467, research D5 row, contract layout and skill updated. Excalidraw 9/9 contract + 2 adapter tests passed after removal.
- dd11088 shared contracts: InputController (capture-phase ownership, camera freeze, touch handover, final-up sample, lostpointercapture), recorder retry budget (8 attempts, then failed with Retry/Export) and mid-stroke backpressure, idempotent append/seal, ManagedIdbStore (blocked/versionchange/late success), incremental refresh plus timings, SaveStatusView, PenTestLog, workload/perf helpers, StubResolver + checkCardRef, dev-gated test hook; tests/browser input-, idb-, perf-contracts. Unit: 15/15 pass. Lint, format and ink-core typecheck clean.
Done, committed in the handoff commit:
- docs/decisions/pen-test-protocol.md (manual kit; HTTPS via CBOARD_DEV_CERT/KEY, still to be wired in vite configs).
- .agents/handoff/slice-d-findings.md: license (v0.18.1 tag LICENSE quoted, URL, sha256) and advisories (11 package entries, 8 unique GHSAs; nanoid and lodash-es unused feature paths, katex unknown; no newer Excalidraw fixes them; the audit "fix" 0.17.6 is pre-bundled, not evidence of a fix).
In progress, UNCOMMITTED in the working tree (subagents stopped mid-task; review before use):
- Slice C (DB guard): packages/postgres/src/migrate.ts, tests/integration/harness.ts, new migrations/002_review_status_guard.sql, AGENTS.md append-only migration line. Not yet tested.
- Slice B (custom board): prototypes/custom-board scaffold (package.json, vite config, tsconfig, camera.ts). Most of the spike is not started. npm install for the workspace and the typecheck script line are not done.
- Slice A (Excalidraw port to the new ink-core API): not started in files. **Excalidraw typecheck/browser tests are currently broken** until main.tsx/adapter.ts are ported (surface + withIdb, no capture div).
- prototypes/tldraw is an empty leftover folder held by a stale user Vite server (pid 24880, port 5173); delete it once that server stops. Custom board uses port 5175.
Known notes:
- node-postgres warns that pgpass-based password lookup is deprecated. Plan: pass credentials through environment configuration (connection URLs or PGPASSWORD per role) instead of pgpass. Not changed yet (not trivial).
- The repo-root React 19.3.1 declaration is approved by the user.
- CanonicalRef.pinned.revision stays optional in contracts; prototypes narrow by kind (revisioned kinds need a revision, immutable ones are pinned by ID only).

## Next step
1. Resume slices A, B, C per the plan (A: port the Excalidraw app, INV-2 boundary tests, card/connector, AppTestHooks, https config, build size; B: custom board spike + spec; C: finish and test the guard + fail-closed migration runner).
2. Integrate: format, lint, typecheck, unit, integration, browser (`--list` first), both builds; run invariant-auditor.
3. Rewrite docs/decisions/canvas.md (A vs B, license, advisory table from the handoff file, 2,000-object numbers, Yjs boundaries, Excluded tldraw), report, and stop for the user's D5 choice.
4. Early Phase 1: source deduplication (SRC-05, D2, T4); batch stroke chunks.

## Lookup
- Use spec-slice.sh for requirement IDs and invariant definitions, including docs/invariants.md.
- PRD line index refreshed after the two-line Phase 0 insertion.
