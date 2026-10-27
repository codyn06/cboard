# Records, operations, and the precondition envelope

Source: `docs/cboard_prd.md` 387-444, `docs/cboard.research.md` 88-101 and 276-292.

## The 25 MVP record types

| # | Layer | Record | Key fields | Notes |
| --- | --- | --- | --- | --- |
| 1 | Sources | Source | locator, identifiers (DOI, arXiv), rights | One per work; DOI/URL dedupe (SRC-05, T4) |
| 2 | Sources | SourceSnapshot | retrieved_at, content_hash, parser_version, rights/retention | Immutable stored version (SRC-02) |
| 3 | Sources | Excerpt | snapshot_id, exact quote, prefix, suffix, page, region, anchor_state | Failed anchor means `unresolved`, never nearest match (EV-02, T5) |
| 4 | Knowledge | Claim | stable id, current revision pointer | |
| 5 | Knowledge | ClaimRevision | text, scope, author, revision n | Rewording creates n+1 and keeps n (EV-03) |
| 6 | Knowledge | EvidenceRelationship | evidence_ref, claim_ref{id,revision}, type, scope, explanation, created_by, extraction_method, review_status, revision | Versioned and reviewable (INV-27) |
| 7 | Knowledge | Finding | statement, scope, evidence, assumptions, limitations, review history | Cannot be reviewed without at least one relationship (EV-10) |
| 8 | Knowledge | Decision | question, options, criteria, evidence, owner, chosen option, pinned versions, revisit conditions | Pins cited versions (EV-11, EV-12) |
| 9 | Analysis | DatasetVersion | content hash, schema, row count, checks | Immutable; re-import creates a new version (NB-01) |
| 10 | Analysis | AnalysisSpec | question, descriptive intent, filters, measure, units | Required before linking a result (NB-03) |
| 11 | Analysis | Run | frozen inputs, manifest | Result visible only after manifest commits (NB-05, T17) |
| 12 | Analysis | Result | immutable values | |
| 13 | Analysis | ResultReference | result_id, selector, field, units, scope, transformation | Points vs relative change is explicit (NB-06, T18) |
| 14 | Governance | Job | question, scope, budget, deadline, subquestions, stopping rule, context policy | Survives restarts; leased (AI-05..09) |
| 15 | Governance | Proposal | operations, dependencies, revision, patch digest | |
| 16 | Governance | Approval | proposal revision, patch digest, selected ops, target revisions | Bound; suspended on change (AI-13, T9) |
| 17 | Governance | AutoPolicy | granted_by, scope frames, allowed_operations, protected, limits, expires_at, revision | See prd 429-444 |
| 18 | Governance | Review | reviewer (human), time, judgment | The only review-state writer (T14) |
| 19 | History | Operation | actor, on_behalf_of, preconditions, idempotency key, causation | |
| 20 | History | Commit | operations, actor, job, policy or approval | Activity view source (EXP-01) |
| 21 | Presentation | Board | | Arrangement, not the whole graph |
| 22 | Presentation | Frame | mode (Auto/Manual), lock | Auto lands only in designated frames |
| 23 | Presentation | Stroke | original points, timestamps, pressure/tilt, pointer type, end_state | Never mutated (INV-2) |
| 24 | Presentation | Card | view_of {id, follow or pinned revision} | Never the only copy (WB-10) |
| 25 | Presentation | Connector | endpoints, style | Visual only until FormalizeConnector (WB-09) |

`TableCell` is an evidence reference kind (row and column anchors, header path,
printed units). It is not a separate MVP record.

## The 21 domain operations

| Group | Operations |
| --- | --- |
| Sources | `AddSource`, `CreateExcerpt` |
| Knowledge | `CreateClaim`, `ReviseClaim`, `CreateEvidenceRelationship`, `AssessRelationship`, `CreateFinding`, `RecordDecision` |
| Board | `CreateCard`, `MoveCard`, `ApplyCleanup`, `FormalizeConnector` |
| Analysis | `ImportDataset`, `RunAnalysis` |
| Agents and governance | `StartJob`, `SubmitProposal`, `ApproveProposal`, `RejectProposal`, `RecordReview` |
| History and portability | `ReverseBatch`, `ExportPackage` |

Key side effects:

- `ReviseClaim`: flag every relationship on the old revision `needs_reassessment`.
- `ApproveProposal`: refuse if the approver is the generating job identity (AI-21, T15).
  Enforce dependency closure (AI-12, T10). Commit atomically (AI-14).
- `RecordReview`: human actor only. This is the only path that sets reviewed.
- `ReverseBatch`: keep objects others edited, mark them "origin reversed", and
  explain. Withdraw objects that have dependents (UND-02..04, T21).
- `ApplyCleanup`: writes fitted geometry and active presentation layers only.
  Never touches stroke points.

## Precondition envelope (every operation)

```json
{
  "op": "ReviseClaim",
  "actor": {"kind": "agent|human", "id": "...", "job_id": "job_... (agents)"},
  "on_behalf_of": "user_...",
  "authz_context": {"policy_id": "pol_...", "policy_revision": 2, "approval_id": null, "grant_id": "..."},
  "targets": [{"id": "clm_...", "expected_revision": 3}],
  "causation": {"job_id": "job_...", "operation_id": "op_..."},
  "idempotency_key": "...",
  "lease": {"worker_id": "...", "fencing_token": 41},
  "payload": {}
}
```

## Commit-time recheck list (inside the applying transaction)

| Check | Fails when |
| --- | --- |
| Initiating user's permissions | Revoked or narrowed |
| Policy revision | Auto policy changed or expired |
| Job grant | Revoked, expired, or exhausted |
| Target revisions | A relied-on target moved |
| Protected status | Target became protected (human-authored, reviewed, decision, edited by others since job start) |
| Lease and fencing token | A newer attempt holds the lease (INV-10) |
| Idempotency key | Already committed (return the prior result) |
| Approved digest | Patch differs from what was approved (INV-17) |

If a check errors rather than fails, route the proposal to Manual (INV-26, T12).
