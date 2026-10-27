# Architecture invariant definitions

These definitions were supplied by the project owner on 2026-10-26 from the
architecture references that were not yet checked into this repository. They
provide explicit definitions for the IDs below; they do not replace the other
invariants and requirements in `cboard_prd.md` and `cboard.research.md`.

| ID | Definition |
| --- | --- |
| INV-1 | Source snapshots and dataset versions are never modified in place; change creates a new version. |
| INV-9 | Generation, execution authorization, incorporation authorization, review, and endorsement are recorded separately; an agent cannot approve its own proposal. |
| INV-16 | Auto incorporation requires a valid standing authorization at commit time. |
| INV-18 | Automatic incorporation never creates a human-review record. |
| INV-21 | Applied cards cannot reference nonexistent canonical objects. |
| INV-26 | A policy evaluation error never results in incorporation; it routes the proposal to Manual. |

## Phase 0 contract and test implications

- Cite INV-1 in snapshot immutability tests. Dataset-version behavior is deferred
  until that record enters scope; its invariant remains binding.
- Cite INV-9 and INV-18 in the agent review and self-approval tests (T14 and T15).
  Only a human `RecordReview` may record human review; approval and review remain
  separate actions and records.
- INV-16 concerns Auto standing authorization. Manual incorporation uses explicit
  approval and still requires authorization at commit time. Both modes share the
  incorporation path required by AI-17.
- Cite INV-21 in a separate `CreateCard` test: a reference to a missing canonical
  object or an object that exists only in an unapplied proposal is rejected.
- Cite INV-26 in T12. An Auto apply attempt with a policy evaluation error commits
  an `ACCEPTED` operation that moves the proposal to `NEEDS_REVIEW` with a stable
  reason code. It writes nothing to the active graph. A later Manual approval
  goes through `ApproveProposal` and still requires authorization.
