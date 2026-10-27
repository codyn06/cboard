# cboard shared state
Updated: 2026-10-26 by Codex · Branch: feat/phase0-contract-review

## Phase
Phase 0, weeks 1–4: Operations, revisions, Cedar, canvas prototypes.
Gate: invariant tests pass and the user chooses the canvas framework.

## Active work
- Checkpoint 1 contract proposal complete; awaiting user review before application code.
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
- Built: contracts, authorization (cedar-wasm 4.14.0 direct; cedar-authorization wrapper drops allow-plus-error diagnostics), postgres (migrations, runtime role), operation-service (15 ops).
- Tests: 56 integration tests against local PostgreSQL 17 (winget). Run with CBOARD_PG_ADMIN_URL set; see README.
- Awaiting user review. Canvas prototypes (tldraw, excalidraw) NOT started.

## Next step
1. Review checkpoint 2; resolve open questions listed in the checkpoint report.
2. Build the two canvas prototypes in parallel, then docs/decisions/canvas.md; user picks the framework (D5).
3. Early Phase 1: source deduplication (SRC-05, D2, T4); batch stroke chunks.

## Lookup
- Use spec-slice.sh for requirement IDs and invariant definitions, including docs/invariants.md.
- PRD line index refreshed after the two-line Phase 0 insertion.
