# Phase 0 checkpoint 1: proposed contracts

Status: checkpoint 2 implemented; checkpoint 2 review decisions (Q1-Q7, Cedar pin,
stale-grant test) applied 2026-10-26.
The user approved the Phase 0 plan, the four additional operations, D1 and D4 on
2026-10-26. Fields and signatures below are proposals for this checkpoint.

## Scope and package boundary

Phase 0 (weeks 1–4): operations, revisions, Cedar, canvas prototypes. The final
phase gate requires passing invariant tests **and a user-selected canvas framework**.
Completing the prototypes alone does not close D5.

Use npm workspaces, strict TypeScript, ESM, a Node.js operation service, and local
PostgreSQL. Production database deployment/tenancy (D9) stays open. No Yjs,
DuckDB-Wasm, model API, hosted service, or product UI in this phase.

| Directory | Ownership and permitted dependencies |
| --- | --- |
| `packages/contracts/` | Pure record, reference, envelope, outcome, validator interfaces; UUID utility |
| `packages/authorization/` | Cedar schema/policies and evaluator adapter; depends on contracts |
| `packages/postgres/` | Private migrations/repositories/transaction adapter; contracts only |
| `packages/operation-service/` | Only runtime semantic writer; contracts, authorization, private PostgreSQL adapter |
| `prototypes/ink-core/` | Framework-independent capture, local chunk persistence, separate cleanup layers |
| `prototypes/custom-board/` | Custom hybrid renderer spike (Canvas 2D ink, DOM cards/text, SVG connectors) over ink-core |
| `prototypes/excalidraw/` | Same exercise and fixtures with a separate adapter |
| `tests/integration/`, `tests/browser/` | PostgreSQL and browser invariant/fault tests |

Prototype storage is isolated from product tables. PostgreSQL credentials and
repository mutation APIs are not exported to prototype or future feature packages.
Migration-owner credentials are separate from the operation-service runtime role
(checkpoint 2 review, Q1): two distinct non-superuser login roles, never `SET ROLE`.
`cboard_migrator` owns the database and applies migrations; `cboard_runtime` has
SELECT/INSERT on append-only tables, UPDATE only on head tables and commit sequences,
and no DELETE, TRUNCATE, REFERENCES, TRIGGER or CREATE. Immutable tables also refuse
TRUNCATE via statement triggers, so even the owner cannot clear history. Production
tenancy (D9) stays open.

Approved dependency set: `pg`, `uuid`, `@cedar-policy/cedar-wasm` (replaces
`@cedar-policy/cedar-authorization`, see below),
`react`, `react-dom`, `@excalidraw/excalidraw` (tldraw removed, user scope decision 2026-10-26); tooling: TypeScript,
Vite, Vitest, Playwright, ESLint, typescript-eslint, Prettier, necessary type
packages. Exact remaining versions will be recorded before installation and
pinned, with the lockfile; additions require approval.

Verified 2026-10-26 using read-only `npm view` and upstream source:

- Approved at the checkpoint 2 review: the adapter uses `@cedar-policy/cedar-wasm`
  pinned at exactly `4.14.0` (`packages/authorization/package.json` and
  `package-lock.json`). It replaces `@cedar-policy/cedar-authorization@0.2.0`, which
  drops `diagnostics.errors` when the decision is allow and so cannot support INV-26.
- `uuid@14.0.3` is published; its [versioned API documentation](https://github.com/uuidjs/uuid/blob/v14.0.3/README.md)
  exposes `v7()`. Use `v7()` and validate generated IDs as version 7.
- The Cedar adapter exposes evaluation diagnostics. A nominal allow with any
  evaluation error is an error for incorporation; the adapter-level test
  `INV26 surfaces evaluation errors even when the decision is allow`
  (`tests/integration/authorization.test.ts`) proves the installed package reports it.
- The evaluator sits behind a narrow `AuthorizationEvaluator` interface in
  `packages/authorization` (request in; decision plus error diagnostics out). The
  operation service imports only that interface, so the underlying package can be
  swapped without touching it.

## Common record and revision rules

All record IDs are UUIDv7; database storage uses `uuid`. Every key is scoped to the
workspace (Q7): record keys are `(workspace_id, kind, id)` (the kind is the typed table)
and every lookup and foreign key includes `workspace_id`. Clients allocate IDs, so global
uniqueness is never relied on for isolation: reusing another workspace's ID creates an
independent object, and a reference to it answers exactly like a missing ID.

Storage is typed per record kind (Q5). Immutable kinds (SourceSnapshot, Excerpt,
ClaimRevision, Approval, Review) are one row per ID. Revisioned kinds keep every revision
in one table and the current pointer in a `<kind>_heads` table. Cross-kind references are
deferred foreign keys in addition to the service checks: snapshot↔source, excerpt→snapshot,
claim head→claim revision, relationship→excerpt and →exact claim revision, review→exact
target revision, frame/stroke/card→board and frame, approval→proposal, and card→its
canonical `view_of` target (plus the exact revision when pinned). Nested structures
(locator, bounds, budget, grant, lease, patch, validation report) are `jsonb` columns. Timestamps are server UTC
instants except input-point timestamps, which preserve capture-relative time.
Each record belongs to a `workspace_id` and carries `created_at`, `created_by`
(human or agent principal), and `created_operation_id`. Principals and workspace
membership come from a trusted authentication/permission interface, never payloads.
No identity provider or workspace-management UI is introduced here.

A revisioned record has a stable ID, an append-only `(id, revision)` history
(positive integers starting at 1), and a current-head pointer. Updating the head
requires its expected revision. Old content and provenance are never overwritten.
Server maintenance metadata stays separate from immutable version content.
Creation preconditions use `expected_revision: null` to mean must not exist.
All referenced IDs must belong to the same workspace and be visible to the actor.
Existing immutable dependencies resolve by ID through reference validation;
they do not use a null expected revision to assert existence.

`CanonicalRef` identifies an allowed knowledge/source record, with either follow
mode or an explicit revision for revisioned targets. Immutable objects are pinned
by their immutable ID. Presentation records contain geometry and references,
never the only copy of canonical knowledge. Stroke points are original
presentation data governed separately by INV-2.

| Record | Proposed fields beyond common metadata | Version strategy |
| --- | --- | --- |
| Source | `locator {kind: url|file|text, value}`, `identifiers {doi?, arxiv?}`, `rights`, `retention_notes`, `latest_snapshot_id` | Revisioned metadata/head; adding content creates a snapshot |
| SourceSnapshot | `source_id`, `retrieved_at`, `content_hash` (SHA-256), `parser_version`, `rights`, `retention_notes`, `content {media_type, text}` | Immutable ID; new snapshot for any content/parser change (INV-1) |
| Excerpt | `snapshot_id`, `exact_quote`, `prefix`, `suffix`, `page?`, `region?`, `start_offset?`, `end_offset?`, `anchor_state: resolved|unresolved` | Immutable anchor assertion; new ID for corrected anchor; never match a nearby quote silently. Offsets are matched character offsets into snapshot text, set only when `resolved` |
| Claim | `current_revision` | Stable identity/head; text lives only in ClaimRevision |
| ClaimRevision | `claim_id`, `revision`, `text`, `scope`, `author`, `supersedes_revision?` | Immutable row, unique `(claim_id, revision)` plus its own UUIDv7 |
| EvidenceRelationship | `evidence_ref`, `claim_ref {id, revision}`, `type`, `scope?`, `explanation`, `extraction_method`, `review_status`, `assessment_state`, `review_ids` | Append-only revisions; reassessment creates a new version (INV-27) |
| Finding | `statement`, `scope`, `evidence_relationship_refs`, `assumptions`, `limitations`, `owner_id`, `review_status`, `review_ids` | Append-only revisions (COL-02); relationship required before human review |
| Decision | `question`, `options`, `criteria`, `evidence_refs`, `assumptions`, `owner_id`, `chosen_option?`, `pinned_versions`, `revisit_conditions`, `review_status`, `review_ids` | Append-only revisions; every cited version pinned (EV-12) |
| Job | `question`, `scope`, `budget`, `deadline`, `subquestions`, `stopping_rule`, `context_policy`, `status`, `grant`, `lease` | Revisioned lifecycle; no scheduler/executor this phase |
| Proposal | `generated_by`, `job_id?`, `operations`, `dependencies`, `patch_revision`, `patch_digest`, `supersedes_proposal_id?`, `state`, `reason_codes`, `validation_report`, `applied_operation_ids` | Revisioned lifecycle; immutable patches identified separately by patch_revision/digest |
| Approval | `proposal_id`, `patch_revision`, `patch_digest`, `selected_operation_ids`, `target_revisions`, `authorized_by`, `authorized_at` | Immutable authorization; validity derived against current patch/targets, never rewritten as review |
| AutoPolicy | `granted_by`, `scope {board_id, frame_ids}`, `allowed_operations`, `protected`, `limits`, `expires_at`, `revoked_at?` | Append-only revisions; exact current revision rechecked at commit |
| Review | `target {kind, id, revision}`, `reviewer_id`, `reviewed_at`, `judgment: reviewed|rejected|changes_requested`, `comment?` | Immutable human assertion (INV-9, INV-18) |
| Operation | `name`, full envelope, payload digest, outcome, resulting refs, `commit_id?`, `parent_operation_id?`, `generation_actor?` | Immutable receipt; rejected/conflicted receipts have no domain commit |
| Commit | `sequence`, `operation_ids`, `actor`, `on_behalf_of`, `job_id?`, `authority_ref?`, `effect: active_graph|governance|presentation`, `outbox_event_ids` | Immutable; unique server sequence per workspace. AppendStrokeChunk commits use `effect: presentation` |
| Board | `title`, `owner_id`, `default_mode: Manual` | Revisioned presentation metadata; no embedded graph copy |
| Frame | `board_id`, `title`, `bounds`, `mode: Manual|Auto`, `locked`, `auto_policy_ref?` | Revisioned; newly created frames Manual in Phase 0 |
| Stroke | `board_id`, `frame_id?`, `pointer_type`, `coordinate_space`, `chunk_refs`, `end_state: open|completed|interrupted|abandoned`, `pressure_reported: boolean|null` | Append-only confirmed chunks and terminal marker; original chunks immutable |
| Card | `board_id`, `frame_id?`, `view_of`, `position`, `size`, `locked` | Revisioned layout; canonical target required (INV-21, WB-10) |

Evidence types: `supports|challenges|qualifies|contextualizes`; review states:
`unreviewed|reviewed|rejected|changes_requested`. `review_status` is human-written
only: only human `RecordReview` can create a Review or set reviewed/rejected/
changes_requested. A separate system-written `assessment_state: current|needs_reassessment`
on EvidenceRelationship (checkpoint 2 review, Q3) is set to `current` on creation and to
`needs_reassessment` by `ReviseClaim`, which leaves `review_status` and past review
history untouched. RecordReview never writes `assessment_state`; the UI combines the
two fields later. Only a human `AssessRelationship` against the current claim revision
returns it to `current`.
`extraction_method` is tagged `manual|rule|model|imported`, with rule/model identifier
where applicable. Evidence ref in Phase 0 resolves only Excerpt. TableCell and
ResultReference remain reserved future variants, rejected as unsupported on apply.
Finding numeric references follow INV-4; unsupported computed results cannot be
inserted through an untyped JSON escape hatch.

Nested field contracts for review:

- `region` is a page-relative rectangle `{x,y,width,height}` with its coordinate
  units recorded; quote/page anchors always identify one immutable snapshot.
- `view_of` is `{kind,id,mode: follow}` or `{kind,id,mode: pinned,revision}`;
  immutable target kinds use a pinned immutable ID with no synthetic revision.
  Card targets may be Source, SourceSnapshot, Excerpt, Claim, EvidenceRelationship,
  Finding or Decision; never Proposal, another Card, or an arbitrary JSON object.
- Board coordinates use finite numbers. Bounds/size require positive width/height.
  A stroke point has `{x,y,t,pressure,tilt_x?,tilt_y?,altitude?,azimuth?}`; `t` is
  monotone milliseconds relative to stroke start. Points are stored raw, exactly as
  captured (checkpoint 2 review, Q6): `pressure` is the required raw value in [0,1],
  including the constant 0.5 a device without pressure hardware reports; angles are
  present only when reported. Stroke chunks carry a SHA-256 digest over the canonical
  JSON of the raw points, a contiguous zero-based index and a UUIDv7; chunk points are
  stored as `json` so the stored text is the serialized raw points.
  Stroke `pressure_reported` is null while open and set when the stroke is sealed,
  derived by the service from all stored raw points (never asserted by a client):
  false when the pointer is a mouse or every point has pressure 0.5, else true. Readers
  ignore constant pressure when it is false. The rule is the shared pure function
  `pressureReported` in `packages/contracts`.
- Job `scope` names workspace, board, destination frame IDs, allowed operation
  names and allowed source locators/types. `budget` records declared counters and
  maxima (requests, tokens, elapsed time and optional cost with currency), not
  implicit unlimited defaults. `context_policy` is snapshot|refresh_selected|refresh_all.
  No retrieval-budget defaults are chosen (D3).
- Job `grant` records issuer, initiating user, granted agent, allowed operations,
  scope, issue/expiry/revocation times, revision and budget counters
  `{operations_applied, commits, requests, tokens, cost?}`, each `{used, max}`
  (checkpoint 2 review, Q4). A successful Auto ApplyProposal consumes
  `operations_applied` (by the number of applied child operations) and `commits` (by one)
  in its own transaction by appending a Job revision; `grant.revision` is unchanged, so
  the worker's `grant_ref` stays valid. Handoffs and Manual applies consume nothing.
  `GRANT_EXHAUSTED` fires when an apply would exceed either maximum. A `grant_ref` whose
  revision no longer matches the grant hands off with `GRANT_REVISION_CHANGED`.
  Deferred: request, token and cost counters are declared but consumed only by the job
  runner, which is deferred to Phase 2. `lease` records
  worker ID, fencing token and expiry. Neither is accepted as a client assertion.
- AutoPolicy `protected` names protected classes; `limits` carries explicit
  `max_cards_per_batch` and `max_ops_per_commit`, never an implicit default (D15).
- Proposal dependencies are an acyclic adjacency list of stable child operation
  IDs; validation/apply use a deterministic topological order. Digest input is
  the immutable operation payloads/envelopes, dependency edges and relied-on
  target revisions in deterministic key order, hashed with SHA-256. Lifecycle
  state, validation timestamps and later Approval IDs are excluded. Authenticated
  apply context is recorded separately, never injected into an approved patch.
- Finding numeric assertions are tagged reported (anchored excerpt/table cell),
  computed (ResultReference) or hypothetical (scenario label and stated inputs).
  Only reported Excerpt-backed and hypothetical variants can be resolved in this
  phase; unsupported table/computed refs fail validation. Decision `options` have
  stable local keys; `chosen_option` must match one, and `pinned_versions` covers
  every cited revisioned object. Neither type has a write endpoint this phase.

The five analysis records (including DatasetVersion) and Connector are not implemented
in this scope. INV-1 defines dataset immutability now; dataset persistence tests are
deferred until ImportDataset exists. Finding/Decision/Job/AutoPolicy get typed
storage contracts, but lack public lifecycle operations this phase. Trusted test
setup may supply authorization fixtures through an explicit test-only adapter;
there is no production seed endpoint or direct feature write path. Production
grant/policy/job administration remains a later named-operation task.

Identifier normalization and cross-locator source deduplication (D2, T4) are not
implemented in this phase; existing-source snapshot additions use an explicit ID.

## Operation envelope and outcomes

Every submitted operation has these fields; required nullable fields distinguish
not-applicable from omitted. The service verifies actor against trusted authn.

| Field | Contract |
| --- | --- |
| `operation_id`, `workspace_id`, `name` | UUIDv7 identity and one of the 16 names below |
| `actor` | `{kind: human|agent, id, job_id: UUIDv7|null}`; job identity required for agent writes |
| `on_behalf_of` | Initiating human ID, checked against delegation/grant |
| `authz_context` | `{action, policy_ref: {id,revision}|null, approval_id: UUIDv7|null, grant_ref: {job_id,revision}|null}`; claims are checked against server records |
| `targets` | Complete array of `{kind,id,expected_revision: integer|null}` covering writes and relied-on existing heads; immutable refs resolved by ID |
| `causation` | `{job_id: UUIDv7|null, operation_id: UUIDv7|null}`; both null permitted only for a root human action |
| `idempotency_key` | Nonempty opaque client key scoped to workspace and actor |
| `lease` | `{worker_id,fencing_token}` for job workers, otherwise null |
| `payload` | Closed, operation-specific object; unknown semantic fields rejected |

Service-derived dependency targets cannot be omitted to bypass validation. The
actor cannot choose a cheaper Cedar action by editing `authz_context.action`.
Created IDs may be allocated by clients with UUIDv7 so proposal dependencies can
refer to them; uniqueness and absence preconditions are enforced at commit.

| Outcome | Receipt |
| --- | --- |
| `ACCEPTED` | `operation_id`, `commit_id`, `commit_sequence` (decimal string), `effect`, resulting IDs/revisions, optional proposal state/reasons |
| `REJECTED` | Stable `reason_code`, safe explanation and optional repair report; no domain/outbox mutations |
| `CONFLICTED` | `reason_code`, `current_revisions [{kind,id,revision|null}]`; no domain/outbox mutations |

An accepted NEEDS_REVIEW transition is a governance commit, not graph application.
Commit sequences are monotone per workspace, allocated transactionally with its
commit record. They are not UUID order or a projection watermark.

Persist receipts keyed by `(workspace_id, actor_id, idempotency_key)` with a digest
over the canonical request (excluding operation_id and the idempotency key).
Same key/same request returns the original receipt, including commit sequence;
same key/different request returns `REJECTED / IDEMPOTENCY_KEY_REUSED`.
Concurrent duplicates serialize on the unique key. Retrying deterministic
rejected/conflicted requests (validation rejections, policy denials, CONFLICTED with
current revisions) returns their receipt; a client that re-reads sends a changed
request with a new key anyway. Transient infrastructure outcomes are never cached
(checkpoint 2 review, Q2): they write no receipt and leave the key free, so an identical
retry can succeed. Transient codes: `SERIALIZATION_RETRY_EXHAUSTED` (returned as
CONFLICTED). Database connection and other infrastructure errors surface as service
errors, not receipts, and likewise write nothing. Governance-only
Manual handoff also replays as one commit. A later human approval/apply uses new
keys. A failed transaction reserves no key and writes no receipt or outbox row.

## Named operations

All payloads also obey the common precondition/visibility/authorization checks.
`apply` below means Cedar's action, not permission to bypass a proposal.

| Operation / Cedar action | Payload and checks | Atomic effects |
| --- | --- | --- |
| AddSource / apply | `source_id`, `snapshot_id`, source metadata, snapshot content/hash/parser fields; both IDs absent or explicit existing-source expected revision | Create source plus immutable snapshot, or append snapshot to the explicitly identified existing source |
| CreateExcerpt / apply | `excerpt_id`, immutable snapshot ID and quote anchors; snapshot active/visible | Server verifies `exact_quote` (with `prefix`/`suffix` where given) against snapshot text. Exactly one exact match: insert `resolved` with `start_offset`/`end_offset`. Zero or multiple matches: insert `unresolved`, no offsets; never choose a nearest candidate. Unresolved anchors cannot support an applied relationship |
| CreateClaim / apply | `claim_id`, `claim_revision_id`, `text`, `scope`; IDs absent | Create claim/head and revision 1 |
| ReviseClaim / apply | `claim_id`, `claim_revision_id`, `text`, `scope`; expected claim head required | Append revision n+1; append versions with `assessment_state: needs_reassessment` (review_status unchanged) for all relationships on n; advance heads in same transaction (T6) |
| CreateEvidenceRelationship / apply | `relationship_id`, evidence/claim refs, type/scope/explanation/method; refs active and revision-compatible | Insert relationship revision 1 as unreviewed |
| RecordReview / review | `review_id`, exact target revision, judgment/comment; human only; target current and reviewable | Append Review and new review-state target revision; no approval or endorsement implied |
| AssessRelationship / review | `relationship_id`, `assessed_claim_ref {id, revision}`, `comment|null`; human only (INV-18, T14); targets carry relationship (expected head, must be `needs_reassessment`) and claim (expected head) | Claim head differs from expected: CONFLICTED `STALE_PRECONDITION`. Assessed revision == claim head: append relationship revision n+1 with `claim_ref` rebound to it and `assessment_state: current`; outcome `assessed_current`. Assessed revision < head (and not older than the revision already bound): append relationship revision n+1 with `claim_ref` rebound to the assessed revision and `assessment_state` left `needs_reassessment`; outcome `assessed_historical` reports the new revision. Assessor and time are that revision's `created_by`/`created_at`; the comment stays in the request digest. It does not imply current support Never writes `review_status`/`review_ids`, creates a Review, or implies an old Review covers the new revision (INV-27) |
| CreateCard / apply | `card_id`, board/frame, `view_of`, position/size; target applied and visible, destination writable | Insert card; reject missing/unapplied target (INV-21) |
| MoveCard / apply | `card_id`, destination frame/position; expected card/destination heads, neither locked | Append layout revision; preserve view_of |
| SubmitProposal / propose | `proposal_id`, generated operation envelopes, dependency DAG, job attribution; ID absent | Persist immutable patch revision 1/digest and validation report, never graph rows; initial SUBMITTED, invalid patches BLOCKED. If `supersedes_proposal_id` is set, the old proposal (same workspace, non-terminal) moves to SUPERSEDED in the same transaction |
| ApproveProposal / approve | `approval_id`, proposal ID/current revision, patch revision/digest, selected operation IDs and all relied-on target revisions | Check dependency closure; append bound Approval, set APPROVED; never review or apply graph. Proposal must not be SUPERSEDED |
| RejectProposal / approve | Proposal ID/current revision, reason | Set REJECTED without deleting patch/history or graph objects |
| CreateBoard / apply | `board_id`, title; ID absent | Create Manual-default board |
| CreateFrame / apply | `frame_id`, board ID, title/bounds; board head checked | Create unlocked Manual frame; no Auto-mode administration shortcut |
| AppendStrokeChunk / apply | `stroke_id`, board/frame, chunk ID/index, confirmed points, pointer metadata, optional terminal state; expected stroke head or absence | First chunk creates stroke; later chunks append only; unique ordered chunk indexes; terminal marker seals stroke. Commit `effect: presentation`; conditional head update only, never inside a Serializable transaction. Phase 1 will batch chunks and may skip per-chunk outbox events; Phase 0 keeps the per-chunk path |
| ApplyProposal / apply | Proposal ID/current revision, patch revision/digest, selected operation IDs, `authority: {kind: Manual,approval_id}|{kind: Auto,policy_id,policy_revision}` | Only path from proposal patch to active graph: recheck authority/dependencies/targets, execute child handlers, update proposal, write one composite commit/outbox |

Root direct human edits use the same authorized handlers and transactions.
Agent graph mutations require ApplyProposal; a direct agent CreateClaim/CreateCard
cannot bypass Manual. Within ApplyProposal, only allowlisted source/knowledge/card
operations execute. Governance, review, board creation and stroke capture cannot
be smuggled into a proposal. Each child keeps generation attribution and full
envelope; the parent records execution/incorporation authority separately (INV-9).
Child operations share the parent's commit sequence and have stable IDs, not
independent transactions or external effects.

`RecordReview` supports EvidenceRelationship, Finding and Decision in Phase 0;
Finding additionally requires an evidence relationship (EV-10). Review binds the
reviewed input revision; its resulting lifecycle revision points back to that
assertion. Historical Review rows remain untouched when reassessment is required.
`AssessRelationship` is a separate human-only operation (Cedar action `review`), not a Review.
Decision note (content identity, SRC-05): different source identities stay separate even
when bytes match (identical error pages never merge); an exact retry of the same ingestion
request replays the original outcome with no new retrieval or snapshot; an explicit
refresh with a new idempotency key may create a new immutable snapshot even if content is
unchanged; source identity ownership is enforced atomically on every AddSource path; no
cross-source snapshot sharing in this phase. Raw-content retention remains an OUTSTANDING
decision, unchanged.
Note (AddSource trust): `locator`, `structure`, `parse_issues` and `raw_sha256` are server-attested. A public AddSource submission that carries any of them is rejected; only the internal ingestion path accepts them.
Endorsement is not implemented or conflated with approval/review.

## Proposal state and Manual handoff

Lifecycle states: SUBMITTED, BLOCKED, NEEDS_REVIEW, APPROVED, PARTIALLY_APPLIED,
APPLIED, REJECTED, SUPERSEDED. Patches are immutable in Phase 0: revising one
submits a new proposal with `supersedes_proposal_id`; no unapproved UpdateProposal
operation is introduced. The old proposal becomes SUPERSEDED in the same
transaction. Approvals bind a proposal ID and patch digest, so an approval on the
old proposal can never authorize the new one, and a SUPERSEDED proposal cannot be
approved or applied (REJECTED / `PROPOSAL_SUPERSEDED`).

Manual path: SubmitProposal -> ApproveProposal -> ApplyProposal(Manual). Approval
is independently authorized and its patch/target bindings are checked again at
application. A changed relied-on target invalidates the approval by derivation;
it returns a conflict and requires a new approval, never silently rebases.
Applied operation IDs cannot be reapplied by a later subset. Dependency closure
may include already-applied prerequisites only if their exact outputs still match.
Rejecting the remaining subset never reverses previously applied objects.

Auto path: SubmitProposal -> ApplyProposal(Auto). A successful attempt requires
the current standing authorization at commit time (INV-16). An otherwise valid
Auto attempt that cannot proceed performs a governance-only ACCEPTED commit:

1. Append the proposal revision with `state: NEEDS_REVIEW` and stable reason codes.
2. Record the apply-attempt receipt and outbox handoff event in that transaction.
3. Write zero active-graph rows and zero Review/Approval records.

Reason codes: `POLICY_EVALUATION_ERROR`, `POLICY_DENIED`, `POLICY_EXPIRED`,
`POLICY_REVISION_CHANGED`, `PROTECTED_TARGET`, `GRANT_MISSING`, `GRANT_REVISION_CHANGED`, `GRANT_REVOKED`,
`GRANT_EXPIRED`, `GRANT_EXHAUSTED`, `LEASE_STALE`, `PERMISSION_REVOKED`,
`LIMIT_EXCEEDED`, `CHECK_ERROR`, `STRUCTURAL_WARNING`.
`PROPOSAL_SUPERSEDED` is a REJECTED reason for approve/apply against a superseded
proposal; it is not a handoff reason.
Return all applicable codes in stable order; do not include sensitive policy data.

This handoff is an internal, narrowly scoped service transition: it cannot create
authority, widen scope, or alter the patch. Actor authentication, workspace
membership/visibility, and proposal access must succeed before the service may
write the governance transition. Loss of that access yields REJECTED, not an
unauthorized update. Payload/structural violations yield REJECTED with repairs;
stale target/proposal revisions yield CONFLICTED as required by COL-02. Neither
is disguised as a successful handoff. A database failure rolls back everything;
NEEDS_REVIEW must be durably committed before returning ACCEPTED.

NEEDS_REVIEW cannot be retried as Auto with a fresh key to escape the handoff;
the next incorporation authority is a new authorized human approval. Manual
approval and subsequent apply still check current permissions and Cedar. An
evaluation error during Manual authorization grants nothing and leaves the
proposal for human resolution; there is no fail-open fallback (INV-26).

## Transaction, validation and Cedar rules

D1: validators are pure application rules behind a `StructuralValidator` interface.
Reports carry `conforms`, `shapes_revision`, and results with `focus_node`, `path`,
`value`, `source_shape`, `constraint`, `severity`, `message`. Violations block,
warnings route Auto to Manual, info is informational. Structure never means truth
or human review (INV-30). References resolve against active rows plus earlier
dependency-ordered writes in the same transaction; proposal JSON is not existence.

D4: conditional head updates protect single-object preconditions. Multi-object
invariants use Serializable transactions, including proposal application,
ReviseClaim reassessment, review and reference-sensitive card creation. Append-only
history/outbox uses unique keys. On SQLSTATE 40001 retry the entire validation and
commit transaction at most three attempts with bounded jitter; then CONFLICTED /
SERIALIZATION_RETRY_EXHAUSTED with current visible revisions (transient: no receipt). Never repeat model,
network, or analysis work. No external effects occur inside the transaction.

At application, recheck initiating-user permissions, policy revision/expiry,
job grant/budget, target heads, protections, lease/fencing, idempotency and approved
digest inside the transaction. Proposal/governance transitions and immutable
audit/outbox rows use the same operation service. Real PostgreSQL constraints
enforce reference integrity/unique revisions; immutable tables deny runtime
UPDATE/DELETE. Fresh-install migrations cannot mark objects reviewed.

Cedar actions are `propose`, `apply`, `review`, `approve`, with trusted human/agent
principals and workspace-scoped resources. Default deny; explicit forbid overrides
permit. Forbid agent review and agent self-approval even under broad permit.
ApplyProposal passes `authority_kind` (Manual|Auto) in the Cedar context: forbid
`apply` with Manual authority unless the principal is human (the approver or
another human holding apply permission). Agents may apply only with Auto authority.
Do not categorically grant agents approval of other proposals; no such permit is
provided in the Phase 0 policy set. Relational visibility remains a separate check.
Grant/policy/approval authority cannot be supplied through source text or proposal
payloads. Error diagnostics always override nominal allow (INV-26).

Outbox events include event ID, workspace, commit sequence, operation IDs and safe
result refs. Handoff events explicitly carry `effect: governance`. No projector or
delivery worker is needed yet; later consumers deduplicate by event/operation ID.

## Ink prototype contract

Use the same capture fixtures in both frameworks. Coalesced confirmed points
retain timestamp order and stable canvas coordinates. Predictions live in a
separate transient buffer cleared on the next pointer event; they never enter
AppendStrokeChunk or local persistence. Fallback when coalescing/prediction APIs
are absent is explicit. Pressure is stored raw (0.5 included) and the
stroke's `pressure_reported` flag marks constant pressure; optional tilt is stored only
when reported. `pointercancel` seals interrupted strokes.

Original chunk content is immutable; mutable head/chunk-count metadata is not
original ink. Persist locally at most 100 ms apart. Crash recovery seals an open
stroke interrupted without changing stored points. Later chunks after sealing
are rejected. Recognition candidate, fitted rectangle and active presentation are
separate prototype layers. Cleanup is explicit, undoable, and Show original
restores identical points. No production cleanup operation/schema is implemented
in this phase; no automatic recognizer thresholds settle D12.

## Acceptance and review gate

| Planned automated test | Required assertion |
| --- | --- |
| INV1_snapshot_append_only | Runtime UPDATE/DELETE of SourceSnapshot refused; new content has a new ID; dataset portion deferred explicitly |
| EV03_claim_revision_append_only | Revision n remains identical after n+1 |
| T14_INV9_INV18_human_review_only | Agent denied even with on_behalf_of human and broad permit; only RecordReview writes a Review or reviewed state |
| T15_INV9_agent_self_approval_denied | Generating identity denied approval despite permit; no authorization/review record created |
| T15b_manual_apply_human_only | Agent ApplyProposal with Manual authority denied despite permit; agent with Auto authority and human with Manual authority evaluated normally |
| EV_excerpt_absent_quote_unresolved | Quote absent from snapshot stored `unresolved`, no offsets |
| EV_excerpt_ambiguous_quote_unresolved | Quote occurring twice without disambiguating prefix/suffix stored `unresolved`; with a disambiguating prefix it resolves with correct offsets |
| T9b_superseded_approval_unusable | Submitting a revision marks old SUPERSEDED in one transaction; old approval cannot approve/apply the new proposal |
| INV21_card_target_must_be_applied | Missing target or target only in unapplied proposal rejected; same-transaction dependency succeeds |
| COL02_stale_precondition_conflicted | CONFLICTED reports current visible revisions and leaves graph/outbox unchanged |
| idempotency_one_commit | Sequential/concurrent duplicate requests return one commit/outbox set; altered payload rejected |
| AI14_composite_rollback | Inject failure after first child; no partial graph, proposal transition, child receipt, commit or outbox |
| T8_manual_cannot_bypass_service | Direct agent handlers and every implemented ingress refuse unapproved graph writes; no claim about future import/Yjs routes |
| T12_INV26_policy_error_manual_handoff | Throw/diagnostic error, including allow-plus-error, yields ACCEPTED NEEDS_REVIEW; exactly one governance commit, zero graph writes |
| INV16_auto_authority_at_commit | Revoke/expire grant or policy at commit barrier; no incorporation; governance handoff |
| INV18_auto_no_human_review | Successful Auto application creates no Review; all added content unreviewed |
| T6_EV05_relationship_reassessment | Three relationships get new versions with `assessment_state: needs_reassessment` and `review_status` untouched (a reviewed one stays reviewed); old claim/relationship/review history intact |
| T9_T10_approval_bindings_and_dependencies | Stale approval unusable; card selection missing dependencies cannot apply |
| T1_T2_INV2_ink_recovery_original | Kill/reload retains confirmed chunks within 100 ms; interrupted state; predictions absent; cleanup restoration exact |

Checks before each implementation commit: format, lint, strict typecheck, relevant
tests. Final gate runs all checks against real PostgreSQL and both framework
prototypes in the supported test browsers; synthetic tests do not prove hardware pen fidelity.
Record actual device/browser observations and license questions in
`docs/decisions/canvas.md`; the user selects the framework.

After this review, land shared contracts first, then parallelize disjoint Cedar,
operation/persistence, and prototype slices as their dependencies become available.
Parent integrates and reviews invariants; no application code starts before
checkpoint 1 approval. Later checkpoints remain operation-service demonstration,
then integrated tests and canvas choice.
