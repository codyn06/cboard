---
name: domain-contracts
description: cboard canonical data model and write path. Use when designing or changing database schemas, migrations, record types, domain operations, preconditions, idempotency, structural validation, Cedar authorization policies, transaction isolation, or concurrency and retry logic. Do not use for canvas rendering, ink capture, or agent prompt design (see whiteboard-ink and agent-pipeline).
---

# Domain contracts

Canonical objects live in PostgreSQL behind one operation service. Everything else
(cards, search, graph views, summaries) is a projection that points at canonical
records and can be rebuilt.

## Before you change anything

- Read `references/records-and-ops.md` for the 25 MVP records, the 21 domain
  operations, and the precondition envelope every operation carries.
- Read `references/validation-and-isolation.md` for structural reports, the three
  number kinds, and which isolation level protects which invariant.
- Adding, renaming, or removing a record type, operation, or canonical field is a
  schema change. **Ask first.**
- D1 (validator), D4 (isolation), and D9 (database deployment) are not settled.
  Do not quietly settle them in code. Build behind an interface and ask.

## Non-negotiable rules

1. **One write path.** Every semantic change goes through a named domain
   operation. Agents, import, sync, and UI all use it. No raw table writes from
   features. (T8)
2. **The envelope is mandatory.** Each operation carries actor, on-behalf-of user,
   authorization context, targets with expected revisions, causation, and an
   idempotency key. Missing fields fail validation.
3. **Revisions, not edits.** Claims, findings, and decisions change only by new
   revisions with preconditions. Stale writes are rejected with the current
   revision. (COL-02)
4. **EvidenceRelationship is its own versioned object.** It binds one
   `evidence_ref` to one `claim_ref` with a specific revision. `ReviseClaim` must
   flag every relationship on the old revision `needs_reassessment` in the same
   transaction. (INV-27, EV-05, T6)
5. **Review state has one writer.** Only `RecordReview` with a human actor sets
   `review_status` to reviewed. No policy, migration, or default does it. Approval
   and review are separate records. (INV-18, AI-19, AI-20, T14)
6. **Structural validation is not verification.** A passing report never appears
   as "verified", "checked", or a green badge. (INV-30, EV-07)
7. **Numbers are typed.** Every number in a finding is one of three kinds: computed
   (a `ResultReference`), reported (an anchored excerpt or table cell), or
   hypothetical (a labeled scenario). There is no fourth kind. (INV-4, EV-06)
8. **Recheck at commit.** Permissions, policy revision, job grant, target
   revisions, protected status, lease and fencing token, idempotency key, and
   approved digest are all rechecked inside the applying transaction. If any
   check errors, route to Manual. Never fail open. (AI-17, INV-16, INV-26, T11, T12)
9. **Outbox in the same transaction.** External effects and projection events are
   written to the outbox with the canonical rows, so a retry never sends twice.
10. **Reversal is five operations.** Undo, withdrawal, supersession, deletion, and
    purge are distinct, each with its own history entry. An object that has
    dependents is withdrawn, not deleted. (UND-04, UND-05)

## Cedar and visibility

- Cedar decides actions (may this principal run this operation on this target).
  Deny overrides allow. Relational visibility checks decide what a principal may
  read or retrieve. Check permissions before retrieval, cache use, lineage
  display, and export.
- Policy evaluation errors are treated as "route to Manual", never as allow.
- Retrieved or imported content never reaches policy inputs that change modes,
  permissions, budgets, or tools. (AI-22, T16)

## Spec slices

```sh
.agents/skills/spec-navigator/scripts/spec-slice.sh prd:387-444       # records, ops, JSON examples
.agents/skills/spec-navigator/scripts/spec-slice.sh research:276-309  # commit checks and isolation
.agents/skills/spec-navigator/scripts/spec-slice.sh research:131-164  # two-layer validation
```
