# cboard shared state
Updated: 2026-10-26 by Claude Code · Branch: feat/phase0-contract-review

## Phase
Phase 0, weeks 1–4: Operations, revisions, Cedar, canvas prototypes.
Gate: invariant tests pass and the user chooses the canvas framework.

## Active work
- Checkpoint 3 (canvas prototypes) complete; awaiting user review and the D5 choice.
- Review artifact: docs/phase0-contracts.md (19 records, 15 operations).
- Requested spec edits: Phase 0 text in PRD; explicit definitions in docs/invariants.md.
- INV-1, INV-9, INV-16, INV-18, INV-21, INV-26 now have owner-supplied definitions.
- No application code, migrations, package manifests, or dependencies installed.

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

## Next step
1. User reviews checkpoint 3: licensing questions, real-device pen sessions, D5 choice (tldraw, excalidraw, or custom).
2. Close prototype gaps if the chosen framework continues: populated-board WB-02 latency, IDB rejection tests, native-tool bypass in navigate mode.
3. Early Phase 1: source deduplication (SRC-05, D2, T4); batch stroke chunks.

## Lookup
- Use spec-slice.sh for requirement IDs and invariant definitions, including docs/invariants.md.
- PRD line index refreshed after the two-line Phase 0 insertion.
