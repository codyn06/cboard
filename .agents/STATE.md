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

## Next step
1. Obtain checkpoint 1 approval for docs/phase0-contracts.md fields/signatures and behavior.
2. Scaffold and land shared contracts first, then dispatch independent implementation slices in parallel.
3. Demonstrate domain/Cedar invariant tests at next checkpoint; finish prototype comparison and request user's D5 choice at the final phase gate.

## Lookup
- Use spec-slice.sh for requirement IDs and invariant definitions, including docs/invariants.md.
- PRD line index refreshed after the two-line Phase 0 insertion.
