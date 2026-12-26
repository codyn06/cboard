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

## Implications of the 2026-11-02 product definition

Source: `product-definition.md`, owner decisions in `decisions/product-redefinition-2026-11-02.md`, and the owner decisions of 2026-12-24 listed at the top of `product-definition.md`. This replaces the 2026-11-01 Phase 2 clarification (backup: `~/.claude/plans/phase2-spec-corrections.patch`).

- **INV-2.** Agents can never modify or delete human-authored elements on the older whiteboards (owner D-9). It does not apply to the scene (owner 2026-12-24): people and agents share the scene's content, so an agent may change or delete a scene node a person made. Original-point immutability is retired from the active path; the older INV-2 text is historical.
- **Answering assistant (deferred, owner D-13).** Not in the milestone. If revived, it performs no domain writes: no operation, commit, outbox event, canonical record, revision, review, approval or proposal. Audit logs (the INV-29 retrieval record and receipt) are application-managed and are not domain writes. Tests compare domain state before and after a run.
- **Agent contributions.** External agents write the graph only through `submit_contribution`. The Reviewer applies each contribution whole or rejects it. Documents are agent-written graph pages that people only read (ADR 0002, replaces D-16).
- **Graph writers (D-17, D-18).** Humans never write graph nodes. The graph's writers are external agents and the code-context extractor (as the agent that runs it). Scene content is not part of the graph, and people write it freely.
- **INV-30 for views.** Document views and nodes never present structural checks as verification.
- **Reviewer.** The Reviewer is a separate, deterministic (non-model) principal that applies graph contributions automatically unless they conflict (owner D-14). Its application is incorporation authority, never human review (INV-9, INV-18, INV-30).
- **INV-16 and INV-26** apply to reviewer auto-apply: authority must be valid at commit time, and a validation or policy evaluation error must never apply a contribution; it rejects it back to the agent (no `NEEDS_REVIEW` queue for graph contributions; D-14).
- **Human whiteboard.** No client shows the older whiteboards since 0.4.0, but the rule stands: agents never write the human ones, at any layer: no MCP tool, a refusal in the access policy (`crates/cboard-core/src/policy.rs`), and a database trigger.
