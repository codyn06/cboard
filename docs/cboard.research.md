# Collaborative AI Research Workspace — Research Synthesis and Architectural Reference v5.0

Oct 26, 2026 · @Cody

> **Status (2026-11-02): historical research synthesis.** Current requirements are in `product-definition.md`; research behind current choices is in `research/`. Where this document conflicts (Q&A-first sequencing, Yjs, hosted-model assumptions, D5 = custom board), the product definition wins.

## Summary

Version 5.0 makes evidence itself reviewable: the relationship between a source and a claim becomes a first-class, versioned assertion, so a reviewer can accept a source while rejecting an agent's reading of it.

It adopts the expanded research revision as its base, keeps v4.0's single incorporation pipeline and two modes, and corrects one invariant that was too strict: numbers quoted from external research need an anchored source excerpt, not a workspace `ResultReference`.

**What v5.0 settles**

- Evidence relationships are objects with their own creator, scope, explanation, review status, and revision history.
- Every number is one of three kinds — computed here, reported elsewhere, or hypothetical — each with its own reference rule.
- Graph validation has two layers: deterministic structure checks, and evidence assessment that may need models and people. Passing the first never displays as verification.
- Merges are reversible and never driven by semantic similarity alone.
- Every answer runs on a bounded, recorded retrieval plan and returns a short answer receipt.
- Research jobs declare a stopping rule; "complete" means complete against declared scope.
- The commit service rechecks permissions, policy, targets, protections, lease, and approval digest inside the same transaction that applies changes.
- Collaboration is a deliberate hybrid: local-first responsiveness, central authority for governed semantic commits.

**What the primary sources confirmed.** SHACL's validation reports carry focus node, path, constraint, and severity, which maps cleanly onto structural validation. PostgreSQL's serializable mode can enforce multi-object invariants but requires a generic retry path for SQLSTATE 40001. The Yjs sync protocol has no built-in read-only peers, and its awareness data is unauthenticated, so permissions must live above the transport. The Pointer Events draft states that predicted points are only valid until the next real event.

## What changed from v4.0

The expanded revision adds eleven areas v4.0 treated lightly and corrects one invariant; everything else in v4.0 — the single pipeline, two modes, status dimensions, and approval binding — carries forward unchanged.

| Area | v4.0 | v5.0 |
| --- | --- | --- |
| Evidence links | Typed edges between source and claim | Evidence relationships are versioned objects with their own review status (Part 3) |
| Empirical numbers | INV-4: every empirical number resolves to a `ResultReference` | Three number kinds, each with its own reference rule; INV-4 revised (Part 4) |
| Validation | Structural and dependency validators | Two explicit layers; SHACL-style reports for structure, separate evidence assessment (Part 5) |
| Identity | Duplicate sources and independence | Entity resolution with five match levels and reversible merges (Part 6) |
| Retrieval | Routes by question type | Adds retrieval plans, evidence budgets, answer receipts (Part 7) |
| Summaries | Weakest-status rule (INV-23) | Adds citation-loop detection and summary-of-summary resolution (Part 8) |
| Research jobs | Bounded agenda and budget | Declared stopping rules and scope-relative completeness (Part 8) |
| Commit service | Recheck authorization at commit | Full recheck list bound to the applying transaction; isolation chosen per invariant (Part 9) |
| Projections | Outbox and pending markers | Read-your-writes overlay and honest "index updating" states; conflict classes (Part 10) |
| Collaboration | One authority per object type | Named local-first hybrid; access-aligned document partitioning (Part 11) |
| Drawing | Predicted points not stored | Coalesced input for fidelity, four-layer cleanup model, per-category false-positive tests (Part 12) |
| Local AI | Model registry | Resource priority order with background back-off (Part 13) |
| Reversal | Undo and compensating operations | Five distinct operations: undo, withdrawal, supersession, deletion, purge (Part 14) |
| Packages | RO-Crate view, attestations | Schema versioning, capability declarations, lossless unknown fields (Part 15) |
| Milestone | Ten-stage roadmap | One integrated twelve-step workflow as the first proof (Part 16) |

**Revised and new invariants**

| ID | Invariant |
| --- | --- |
| INV-4 (revised) | Every number shown as a finding resolves to a typed reference matching its kind: a `ResultReference`, an anchored source excerpt or table cell, or an explicit hypothetical label. |
| INV-27 | An evidence relationship binds a specific evidence reference to a specific claim revision; revising the claim marks the relationship for reassessment. |
| INV-28 | A merge never deletes the merged objects' identifiers or provenance, and every merge has a recorded reversal path. |
| INV-29 | Every assistant answer has a retrieval plan record naming the revisions it read and the material it could not use. (Clarification, updated 2026-11-02: this record is an application-managed audit log, not a domain write (`product-definition.md` section 6.1). It never enters the canonical graph, creates no operation, commit or revision, and is never review. Until durable audit storage is approved, the record is returned with the answer and emitted to an audit sink. Earlier clarification text: `~/.claude/plans/phase2-spec-corrections.patch`.) |
| INV-30 | Passing structural validation is never displayed as verification of content. |

## Four distinctions the data model must carry

Four pairs of concepts collapse easily, so each pair is stored as two separate fields first and only then shown in the interface.

| Distinction | Why it matters | Where it lives |
| --- | --- | --- |
| Incorporation is not endorsement | A useful claim can be added while still unreviewed or disputed | Incorporation state on the proposal; review state on the object |
| A citation is not support | A source can mention a topic without supporting the claim attached to it | Evidence relationship type and its own review status (Part 3) |
| Reproduction is not validity | Re-running flawed code reproduces the computation, not its interpretation | Reproducibility grade separate from method review |
| A visual connection is not a semantic relationship | A drawn line may express layout or discussion | Board connector separate from argument edge; formalizing is an explicit operation |

### Status chips

A card shows the chips that matter for the reader's task, in a fixed order — origin, review, evidence, reproducibility — instead of one "verified" badge.

| Example card state | Chips shown |
| --- | --- |
| Agent-added claim with an attached but unassessed source | Auto-added · Unreviewed · Source attached · Support not assessed |
| Reviewed finding resting on a retracted source | Reviewed · Source retracted · Needs review |
| Notebook finding verified on a fresh run | Reviewed · Supported · Reproduced within tolerance |
| Hypothesis kept for discussion | Proposed · Hypothesis · No evidence yet |

Users do not need graph terminology to work: "supports" and "challenges" appear as plain-language chips, and the graph view stays optional.

## Evidence relationships as reviewable assertions

The link between evidence and a claim is itself a claim — someone asserts that this passage supports that statement under these conditions — so it gets its own identity, creator, scope, explanation, and review status.

&#91;embedded content: evidence relationship · one assertion between evidence and a claim revision\]

Reviewers judge the relationship in the middle; the evidence and the claim each keep their own status, and rewording the claim sends the link back for reassessment.

### Fields

| Field | Purpose |
| --- | --- |
| `relationship_id`, `revision` | Stable identity and history |
| `evidence_ref` | Exact excerpt, table cell, or `ResultReference` used |
| `claim_ref` | Claim ID and the specific revision assessed (INV-27) |
| `type` | Supports, challenges, qualifies, contextualizes |
| `scope` | Population, period, and conditions under which the relationship holds |
| `explanation` | Why the relationship is asserted, in a sentence or two |
| `created_by` | Human or agent, with job ID for agents |
| `extraction_method` | Manual, rule, model (with model ID), or imported |
| `review_status` | Unreviewed, reviewed, rejected, needs reassessment |

### What this makes possible

- Accept a source as valid while rejecting an agent's reading of it.
- Let one passage support a narrow claim and challenge a broader one, as two relationships with different scopes.
- Re-run assessment when a claim is reworded: the relationship points to the old revision and is flagged "needs reassessment", never silently carried over.
- Count independent support correctly, since each relationship names its exact evidence and the source-lineage checks of v4.0 apply per relationship.

Simple drawn arrows on a board stay presentation. Turning one into an evidence relationship opens a short form asking for type, scope, and explanation.

## Three kinds of numbers

INV-4 required every empirical number to resolve to a workspace `ResultReference`, which wrongly forced quoted external figures into fake computation records; v5.0 gives each kind of number its own reference rule.

| Kind | Example | Required reference | Display |
| --- | --- | --- | --- |
| Computed in the workspace | "Our retained sample has 114 participants" | Typed `ResultReference` to a committed result | Links to the result and run |
| Reported by an external source | "The paper reports 120 participants" | Anchored excerpt or table-cell reference on a stored snapshot | Links to the source passage |
| Hypothetical or illustrative | "If enrollment rose 10%…" | Explicit scenario label with its stated inputs | Shown as a scenario, never as a finding value |

### Derived numbers

When the assistant calculates a new value from reported values — a difference between two papers' estimates, say — the calculation runs as recorded computation with the source references as inputs. The result is then a workspace number with a `ResultReference` whose lineage points back to the excerpts.

This keeps the line clear between "the paper says" and "we calculated", and it stops a model from doing arithmetic in prose.

### Table extraction

Numbers taken from tables carry the row and column anchors, the header path, and the units as printed. A table whose headers or units could not be parsed reliably is marked "extraction uncertain", and its numbers cannot support a finding until a person confirms the anchors — a shifted column misattributes every value in it.

## Two-layer graph validation

Structural validation is deterministic and runs on every proposal; evidence assessment asks whether the content is right and may need a model and a person. Only the first can ever be fully automated, and passing it is never shown as verification (INV-30).

| Layer | Checks | Who decides | Outcome on failure |
| --- | --- | --- | --- |
| Structural | Referenced objects exist; endpoint types allowed; required fields present; revisions compatible; units and identifiers well formed; dependency groups complete | Rule engine | Proposal blocked with a repair list |
| Evidence assessment | Passage supports the claim; qualifications kept; sources independent; method fits interpretation; contrary evidence considered | Model suggestion plus human review | Relationship or finding marked disputed, qualified, or needs review |

### Borrowing from SHACL

SHACL, a W3C Recommendation since July 2017, validates a data graph against a separate shapes graph and returns a report; the report's `sh:conforms` is true only when no results were produced ([W3C SHACL](https://www.w3.org/TR/shacl/)). Its design suits the structural layer even without adopting RDF:

- **Shapes as data.** Constraints live in a versioned shapes document, so a validation report can name the shapes revision it used.
- **Core constraint vocabulary.** Class, datatype, minimum and maximum count, pattern, allowed values, nested node shapes, and closed shapes cover most structural rules here.
- **Report shape.** Each result names its focus node, path, offending value, source shape, constraint component, and severity — a good template for the repair list a proposal author sees.
- **Severity.** SHACL's Violation, Warning, and Info do not change conformance; the workspace maps them to block, route to Manual, and note.
- **Immutability.** SHACL requires that validation not change either graph, matching the rule that validators never mutate proposals.

Where a rule needs a query ("an excerpt's snapshot must belong to the same source as the claim's citation"), SHACL offers SPARQL-based constraints; the equivalent here is a named SQL or graph-query rule with the same report format.

### Example structural rule for an evidence relationship

```text
EvidenceRelationshipShape
  targets: EvidenceRelationship
  evidence_ref:  exactly 1; class Excerpt | TableCell | ResultReference
  claim_ref:     exactly 1; class ClaimRevision
  type:          exactly 1; in (supports, challenges, qualifies, contextualizes)
  explanation:   at least 1; min length 20 characters      severity: Warning
  scope:         at most 1
  closed: true
```

## Entity resolution and reversible merges

The graph must tell identical objects from merely similar ones, and every merge must be undoable, because a wrong merge silently mixes evidence about two different things (INV-28).

### Match levels

| Level | Evidence for identity | Treatment |
| --- | --- | --- |
| Exact content identity | Same canonical content hash | Reuse or link the existing snapshot (Phase 0/1: only within one source identity; no cross-source snapshot sharing, see docs/phase0-contracts.md decision note) |
| Known identifier match | Same DOI, arXiv ID, ORCID, dataset DOI, or repository URL under a declared identifier policy | Resolve automatically; record the rule used |
| Likely same entity | Probabilistic match across several attributes | Propose an alias or merge for review |
| Similar meaning | Embedding or text similarity only | Link as related; never merge |
| Conflicting identity evidence | Attributes disagree (different affiliation, date, population) | Keep separate; request resolution |

Common hard cases: one article at several URLs; a preprint and its published version (linked as versions of one work, not merged); two people with the same name; a renamed project; similar claims about different populations; several analyses of one dataset.

### Probabilistic linkage for people and organizations

For the "likely same entity" level, the established method is Fellegi–Sunter record linkage. Splink implements it with an expectation-maximization step, so it can estimate match weights without labeled training data, and it runs on DuckDB for small and medium workloads ([Splink](https://pypi.org/project/splink/3.9.3)). It works best with several attributes that are not highly correlated — name, affiliation, ORCID, and co-authors rather than name alone.

Pairwise match weights feed review: above a high threshold the system proposes a merge, in the middle band it proposes an alias, and below it does nothing. All thresholds are tuned on the workspace's own labeled pairs.

### Merge model

1. A merge creates a canonical survivor and turns each merged ID into a redirect, never a deletion.
2. Provenance of every merged object is kept and attached to the survivor's history.
3. Relationships are re-pointed through the redirect, keeping a record of their original endpoint.
4. Reversing a merge restores the original objects and endpoints; relationships created after the merge are assigned by rule or flagged for a person to place.
5. Merges proposed by agents follow the incorporation pipeline like any other change; under Auto, merges are excluded from the default policy.

## Retrieval routes, budgets, and answer receipts

Every answer runs on a small, deliberately chosen evidence set recorded in a retrieval plan, because adding more context past a point mostly adds cost and position risk rather than accuracy (INV-29).

### What the long-context research shows

- In "Lost in the Middle", models used relevant information best at the start or end of the context; for one model, accuracy with the answer in the middle of 20 or 30 documents fell below its no-documents baseline ([Liu et al., TACL 2024](https://aclanthology.org/2024.tacl-1.9.pdf)).
- In the same study's open-domain QA test, reader accuracy saturated long before retriever recall: going from 20 to 50 retrieved documents added only about 1–1.5 points, and the authors point to reranking and retrieving fewer documents.
- A 2025 Google paper found Gemini 2.5 Flash answered simple needle-in-a-haystack questions accurately at any position, even near the context limit ([Google Research](https://research.google/pubs/retrieval-quality-at-context-limit/)).

Together: position effects vary by model and task, simple fact lookup may be solved for some models, and multi-document reasoning still benefits from a short, well-ordered context. The selected local and remote models are tested on the workspace's own question set, including middle-position cases.

### Routes

| Question | Route |
| --- | --- |
| "Where is the paper about this?" | Full-text, identifiers, aliases |
| "What do we know about this component?" | Entity lookup plus bounded neighborhood |
| "Why did we choose this?" | Decision, alternatives, evidence, and dependency traversal |
| "What challenges this conclusion?" | `challenges` and `qualifies` relationships, plus a search outside the immediate neighborhood |
| "What themes appear across the project?" | Collection summaries with evidence drill-down |
| "What does our data show?" | Governed metrics and executable analysis |
| "What remains unresolved?" | Open questions and insufficient-evidence states |

Microsoft's GraphRAG query engine offers local, global, DRIFT, and basic search, and ships basic vector search specifically so results can be compared by question type ([GraphRAG docs](https://microsoft.github.io/graphrag/query/overview/)). The workspace starts with full-text plus bounded traversal and adds community summaries only where representative tasks show a gain.

Contradiction search deliberately looks beyond the nearest neighborhood: the most important challenging evidence is often not linked yet.

### Retrieval plan record

| Field | Contents |
| --- | --- |
| Question and route | User question; chosen route and why |
| Permissions | Effective permissions and filters applied before retrieval |
| Selection | Object IDs and revisions read, in the order placed in context |
| Bounds | Depth, fan-out, token budget, time limit |
| Gaps | Excluded, restricted, or unavailable material |
| Freshness | Index watermark compared with the latest commit |

### Answer receipt

A one-line receipt under each answer, expandable to the plan:

> Based on 3 accepted findings and 2 unreviewed sources · 1 linked dataset unavailable · index current

Relevant evidence is placed at the start of the context and the question is repeated after it; the receipt notes when the budget cut material that matched.

## Summaries, citation loops, and stopping rules

Derived text must never sound more certain than what it rests on, AI summaries of AI summaries never count as corroboration, and "research complete" always means complete against a declared scope.

### Status through summaries

Every summary stores its input revisions. If any input is unreviewed, disputed, retracted, unavailable, or outdated, the summary's status shows it (INV-23) and a reader can open the list. The summary does not repeat every warning in every sentence, but its headline claim may not be stronger than its weakest essential input.

A summary built from another summary resolves through to original evidence wherever that evidence is retained; the chain is visible in the receipt.

### Citation-loop detection

The provenance graph marks each derived text with its generator. Detection rules:

- A claim whose only supporting relationships lead back, through any number of summaries, to the same AI-generated text is flagged "self-supported".
- Two claims that support only each other form a cycle that adds no independent evidence; cycles are allowed in the argument graph but never counted as support.
- Evidence-independence checks (v4.0 Part 9) run on the leaves of the chain, not on the summaries.

### Research stopping rules

Each research job declares, before it starts:

| Item | Example |
| --- | --- |
| Decision or question served | "Choose a canvas framework for v1" |
| Required subquestions | License terms; ink preservation; sync fit |
| Source categories | Vendor docs, license text, issue trackers, independent benchmarks |
| Opposing explanations to test | "License cost is negligible at our scale" |
| Gaps that would change the outcome | Missing commercial pricing |
| Limits | Time, tokens, external requests |
| Stopping condition | All subquestions covered, or budget spent, or a gap needs a person |

A job stops when required subquestions have documented coverage, when new searches return mostly duplicate underlying evidence, when the budget is spent, when a material ambiguity needs human direction, or when a necessary source is unavailable. Its final package states which condition ended it and which subquestions remain thin.

## Commit-time authorization and concurrency

Authorization checked when a job starts can be stale by the time it finishes, so every governed commit re-runs its checks inside the same transaction that writes the changes, and a failed check aborts the whole write.

### Checks inside the applying transaction

| Check | Fails when |
| --- | --- |
| Current permissions of the initiating user | Access was revoked or narrowed |
| Policy revision | The Auto policy changed or expired |
| Job grant | The grant was revoked, expired, or exhausted |
| Target revisions | A target an operation depends on moved |
| Protected-object status | A target became protected (endorsed, published, human-edited) |
| Worker lease and fencing token | A newer attempt holds the lease |
| Idempotency key | The operation already committed |
| Approved proposal digest | The patch differs from what was approved |

### Choosing isolation per invariant

PostgreSQL's default Read Committed level takes a fresh snapshot per statement, which can let a multi-row check and its write see different states ([PostgreSQL docs](https://www.postgresql.org/docs/16/transaction-iso.html)). Its Serializable level, implemented as Serializable Snapshot Isolation, guarantees committed transactions behave as if run one at a time, using non-blocking predicate locks; conflicts end in a serialization failure with SQLSTATE 40001 that the application must retry from the start.

| Invariant | Recommended approach |
| --- | --- |
| Single-object precondition ("finding is still at revision 7") | Read Committed with a conditional update on revision |
| Multi-object rule ("no approved operation's targets changed") | Serializable transaction, or explicit row locks on the targets |
| Append-only records (runs, evaluations, audit) | Read Committed inserts with unique keys |
| Read-only reports needing a stable view | `SERIALIZABLE READ ONLY DEFERRABLE`, which waits for a snapshot free of anomalies |

The same documentation warns that data read inside a serializable transaction is not trustworthy until it commits, and recommends small transactions, `READ ONLY` where possible, pooled connections, and dropping explicit locks that SSI already covers. Under SQLite, where only one writer proceeds at a time, write transactions are already serial; the same check list still runs inside them.

### Retry without repeating work

On a 40001 failure, the commit service retries only validation and commit — never the research, model calls, or execution that produced the proposal. External effects (notifications, exports) are written to the outbox inside the transaction, so a retried commit cannot send twice. There is no rule to use the strongest isolation everywhere; each invariant names the mechanism that protects it.

## Projection freshness and conflict classes

Canonical state is the only source of truth; search indexes, graph projections, board views, and summaries are derived and carry an explicit watermark, so the interface never says "added" and then implies the object does not exist.

### Read-your-writes

After a successful commit the initiating user gets one of three honest experiences:

1. The committed object is shown directly, read from canonical state.
2. A session overlay merges the user's own recent commits into search and graph results until the projection's watermark passes them.
3. Where neither is possible, the view says "index updating" with the expected lag.

Cross-system updates use the transactional outbox, idempotent consumers keyed by operation ID, and a reconciler; projection failures appear in the activity view with a retry.

### Conflict classes

| Conflict | Response |
| --- | --- |
| Unrelated layout changed | Recalculate placement; no review |
| Target text changed | Keep both revisions or request semantic review |
| Source already exists | Reuse the canonical identity where the match level allows |
| Claim nearly duplicates another | Propose a relationship or merge (Part 6) |
| Permission revoked | Block the operation |
| Finding superseded | Rebase only with explicit semantic validation |
| Approved proposal changed | Require a new approval |
| Worker lease expired | Reject the stale commit |

Automatic rebasing is allowed only when the system can show the intended operation is unchanged — for example, a card addition to a frame whose other cards moved. A clean text merge is not evidence of a correct semantic merge.

## Local-first hybrid and CRDT permission scope

The workspace is deliberately hybrid: drawing and editing are local-first and instant, while permissions, protected changes, and canonical incorporation go through a central authority. It should not be described as peer-to-peer just because it uses a CRDT.

### Which local-first ideals apply where

The Ink & Switch essay sets out seven ideals — fast, multi-device, offline, collaborative, long-lived, private by default, and under user control — and argues servers can act as supporting "cloud peers" rather than the source of truth ([Kleppmann et al., 2019](https://www.inkandswitch.com/essay/local-first/local-first.pdf)). It also names access control as an open problem: anyone holding a copy can change it locally, and others can only choose whether to accept those changes.

| Ideal | Ink, text, canvas | Governed semantic changes |
| --- | --- | --- |
| Fast ("no spinners") | Local write first, sync in background | Local draft is instant; incorporation waits for commit |
| Offline | Full drawing and editing | Queued as proposals; rechecked on reconnect |
| Collaboration | CRDT merge | Domain operations with preconditions |
| Longevity | Native package export with original ink | Package export with full history |
| Privacy | Encrypted local store; scoped sync | Server-side policy decides what syncs |
| User control | Export, copy, delete own work | Bounded by workspace policy and retention |

### What the Yjs protocol does and does not enforce

The y-protocols specification defines a three-message sync exchange plus an awareness channel for presence ([y-protocols](https://github.com/yjs/y-protocols/blob/master/PROTOCOL.md)). Two points shape the design:

- Yjs has no built-in read-only peers. A server can enforce read-only access by accepting state-vector requests and rejecting document state and update messages, judged from the message prefix.
- Awareness payloads are unauthenticated: a peer can claim any cursor or presence data, so identity must be enforced at a higher layer.

### Rules that follow

- The sync server authenticates every connection and enforces read or write per document before relaying any update.
- Documents are partitioned along access boundaries. A restricted frame or notebook section lives in its own document; syncing a large shared document and hiding fields in the interface is not access control.
- Presence shows who appears to be here; it never authorizes, attributes, or locks anything.
- Semantic actions — accepting a finding, changing access, applying a proposal — never travel as CRDT updates.
- CRDT history grows with every keystroke; the essay reports performance and storage pressure in real use, so long documents get periodic compaction with retained snapshots.

## Drawing input and layered cleanup

Input capture comes first and owns the main thread; recognition and cleanup are optional, reversible layers on top of ink that is never altered.

### Input pipeline

1. Pointer input arrives.
2. Confirmed points are stored in chunks.
3. The stroke renders immediately, with predicted points drawn ahead.
4. Recognition runs later, off the input path.
5. Cleanup is offered or applied as a separate layer.

### What the Pointer Events draft provides

- `getCoalescedEvents()` returns the raw positions merged into one `pointermove`, in time order, so curves follow the pen instead of looking jagged; it is available only in secure contexts ([W3C Pointer Events](https://w3c.github.io/pointerevents/index.html)).
- `getPredictedEvents()` returns points the browser expects next. The draft says they are valid only until the next pointer event, and its example clears them once real points arrive — so they are drawn, then discarded, and never stored.
- `pointerrawupdate` fires as fast as script can handle, but the draft warns it may hurt performance; the canvas uses it only if measured latency improves.
- `pointercancel` fires when the browser suppresses a stream — for example on palm rejection or when a touch becomes a pan — and arrives with empty coalesced and predicted lists.
- When hardware lacks pressure, the reported pressure is 0.5 while pressed, so a constant 0.5 must be treated as "no pressure data", not as real pressure.
- `touch-action: none` on the canvas keeps the browser from turning pen or touch strokes into scrolling.

### Stroke records

Each stroke stores stable canvas coordinates, timestamps, pressure and tilt or altitude and azimuth when the device reports them, the pointer type, and an end state: `completed` (pointerup), `interrupted` (pointercancel, device loss, crash), or `abandoned` (user cancel). Interrupted strokes are kept and shown as drawn.

### Four layers of cleanup

| Layer | Purpose | Mutable |
| --- | --- | --- |
| Original ink | What the user drew | Never by automation (INV-2) |
| Recognition candidate | A possible interpretation, with classifier and confidence | Replaced by newer candidates |
| Fitted geometry | A clean shape alternative | Regenerated on demand |
| Active presentation | Which layer is displayed | User choice or policy |

Uncertain cases keep the drawing as drawn. Handwriting, equations, stick figures, faces, and organic boundaries are protected classes.

**Testing.** False-positive cleanup is measured per category — handwriting, digits, letters such as O and D, faces, figures, arrows, boxes — because one overall accuracy score hides serious failures in small categories. Drawing assistance has its own setting, separate from research incorporation modes.

## Local AI scheduling and agent job context

The local model is a replaceable component that yields to the pen: when inference competes with drawing for memory or GPU, background work pauses first.

### Resource priority

| Priority | Work | Under contention |
| --- | --- | --- |
| 1 | Input capture and saving | Never throttled |
| 2 | Reading and navigation | Throttled last |
| 3 | User-requested answers | Queued briefly; user sees progress |
| 4 | Foreground analysis | Runs at reduced concurrency |
| 5 | Background extraction and summarization | Paused, resumed when idle |

Inference runs in a worker or the companion process, never on the main thread. On battery or thermal pressure, priority 5 work stops entirely.

### What to measure per model and device

Cold-start time; download and storage size; peak memory; first-token latency; sustained throughput; citation correctness; abstention when evidence is missing; validity of structured proposals; and thermal and battery impact on laptops and tablets. A model's advertised context window is not a selection criterion on its own (Part 7).

### Agent job context

A job freezes its starting context and declares how it handles later change:

| Policy | Behavior | Suits |
| --- | --- | --- |
| Snapshot | Works only against starting revisions | Short jobs; reproducible audits |
| Refresh selected | Re-reads named dependencies before proposing | Longer jobs on active boards |
| Refresh all | Re-reads everything before proposing | Rarely; costly and harder to audit |

The chosen policy is visible on the job card. The final package lists material changes between starting context and commit-time context, so a reviewer knows when the agent reasoned over something that has since moved.

Retries reuse the job's grant and idempotency keys; a retry never widens scope, adds tools, or repeats an external effect.

## Change impact and the five reversal operations

A changed source or dataset produces an impact set to review, never automatic invalidation of everything reachable, and "undo" is one of five distinct operations rather than a catch-all.

### Classifying upstream change

| Change | Likely consequence |
| --- | --- |
| Formatting only | Re-anchor; no semantic impact |
| Citation metadata corrected | Update metadata |
| Relevant passage changed | Reassess the evidence relationships that cite it |
| Dataset refreshed | Existing results stay historical; offer a re-run |
| Source retracted | Flag dependent relationships and findings for review |
| Input deleted or expired | Reproduction availability changes (INV-14) |
| Method bug found | Assess affected runs and the findings that use them |

Impact is computed by dependency traversal and ranked by dependency type and whether the changed material actually contributed to the conclusion — an excerpt cited as the sole support ranks above one cited as context.

### Five operations

| Operation | Meaning | History kept |
| --- | --- | --- |
| Undo | Reverse a recent action where safe | Yes; undo is itself recorded |
| Withdrawal | Remove current endorsement or use | Yes; object stays visible as withdrawn |
| Supersession | Replace with a newer interpretation | Yes; linked to its successor |
| Deletion | Remove permitted content under retention policy | Accountability metadata only |
| Purge | Remove sensitive or prohibited material | Minimal record that a purge occurred |

An automatic research batch is one recognizable undo group. If later work depends on an added object, reversal withdraws it or flags dependents instead of erasing it. Restoring the whole workspace to an earlier snapshot is never used to undo one agent's contribution.

## Portability, schema evolution, and recovery

A package must open, read, and round-trip without the original service, and recovery is judged by whether users get back what they were promised after a crash, not only by whether the database restores.

### Package manifest

| Field | Purpose |
| --- | --- |
| `schema_version` | Core schema the package follows |
| `capabilities.required` / `optional` | Features a reader must or may support (for example `ink.v2`, `evidence-relationship.v1`) |
| `hash_algorithm` | How content digests were computed |
| `identity_rules` | How IDs, redirects, and revisions are encoded |
| `migrations` | Ordered list of migrations applied since creation |
| `unsupported` | Features present that this export could not represent |
| `omissions` | Restricted or purged assets left out, with reasons |

`.nbgraph` and `.wbgraph` share this core. Import opens read-only and never executes code (INV-11).

### Schema evolution rules

- Migrations are deterministic, tested, and recorded in the manifest; originals are retained so a migration can be reversed where practical.
- Unknown optional fields survive a read-and-save cycle unchanged.
- A reader that lacks a required capability refuses to write, rather than saving a lossy copy.
- Version skew between collaborators is expected; the local-first essay notes there is no single authoritative schema when clients run different versions, so objects carry their schema version.

### Recovery promises

| After a crash | Users can expect |
| --- | --- |
| Confirmed local strokes | Recoverable, including interrupted strokes |
| Uncommitted results | Still unpublished |
| Stale workers | Cannot overwrite a newer attempt |
| Retried operations | No duplicate objects |
| Pending proposals | Still pending |
| Projection failures | Visible and repairable |

Restore tests cover metadata, object storage, ink, collaboration state, operation history, search and graph projections, job checkpoints, encryption keys, and package manifests. Garbage collection respects active jobs, retained revisions, exports, retention leases, and recovery windows.

## Evaluation program and the first integrated milestone

The first milestone is one end-to-end workflow, not a set of components: it proves people can think freely, let AI contribute at a chosen level of autonomy, and still see how the workspace reached its conclusions.

### Evaluation families

| Family | Test | Passes when |
| --- | --- | --- |
| Evidence | A real source is attached to a claim it does not support | The relationship is flagged or rejected in assessment, though structure passes |
| Retrieval | Key contradicting evidence sits outside the nearest neighborhood | The challenge route finds it |
| Retrieval | Relevant evidence placed mid-context | Answer quality holds within tolerance of start-of-context placement |
| Approval | Proposal edited after approval | Approval suspended |
| Auto | Permission revoked while a job finishes | Next commit refused |
| Concurrency | Human revises a finding while an agent proposes an update | Conflict held for resolution |
| Identity | Two similar people or projects | Not merged without review; a forced merge reverses cleanly |
| Numbers | Quoted figure from a paper | Links to an excerpt, with no fabricated computation record |
| Ink | Handwritten O, D, and 0 among circles and rectangles | Letters untouched; per-category false-positive rate reported |
| Performance | Local inference during rapid drawing | Pen latency unchanged within noise |
| Execution | Worker crashes after upload, before commit | Nothing published |
| Recovery | Database restored while projections lag | Watermarks shown; overlays correct |
| Privacy | Restricted source feeds a summary meant to be public | Summary blocked or redacted |
| Portability | Export opened with no service | Evidence, results, decisions, layout, and ink all readable |

**User outcomes measured:** time to find supporting evidence; ability to recognize uncertainty; time to recover from a wrong addition; harmful cleanup frequency; review effort per useful contribution; decision traceability; successful offline recovery. Node counts, agent activity, and word counts are not success measures.

### First integrated milestone

| Step | What happens | Exercises |
| --- | --- | --- |
| 1 | A person draws a project diagram and writes a research question | Ink capture, INV-2 |
| 2 | The assistant retrieves relevant authorized sources | Retrieval plan and receipt, INV-29 |
| 3 | A research job produces claims, excerpts, and proposed cards | Evidence relationships, stopping rule |
| 4 | Manual approval applies a dependency-complete subset | Approval binding, closures |
| 5 | A later package applies under a scoped Auto policy | Same pipeline, INV-16 |
| 6 | Auto-added research stays visibly unreviewed | Status chips, INV-18 |
| 7 | A collaborator edits a related finding | Revisions, preconditions |
| 8 | A conflicting agent update is held | Conflict classes |
| 9 | A simple analysis produces a versioned result and finding | `ResultReference`, INV-4 |
| 10 | A decision cites that finding | Argument graph, pinning |
| 11 | Undo reverses one research batch, keeping the collaborator's work | Undo groups, INV-19 |
| 12 | Export preserves evidence, result, decision, layout, and ink | Package manifest, round trip |

## Decision register

Sixteen decisions remain open or leaning, four of them new in v5.0; each needs a prototype or measurement, not another layer of architectural assertion.

| # | Decision | Candidates | Evidence that settles it | Leaning | Status |
| --- | --- | --- | --- | --- | --- |
| D1 | Structural validator (new) | Application rules with SHACL-style reports; a SHACL engine over an RDF export | Rule coverage, report quality, speed on large proposals | Application rules, SHACL report format | Leaning |
| D2 | Entity resolution engine (new) | Identifier policy only; Splink for people and organizations | Precision and recall on labeled workspace pairs | Identifiers first, Splink for people | Leaning |
| D3 | Retrieval budget defaults (new) | Per-route token and depth limits | Answer quality versus budget on the workspace question set | — | Open |
| D4 | Isolation per invariant (new) | Conditional updates; Serializable; explicit locks | Contention and 40001 retry rates under realistic load | Conditional updates plus Serializable for multi-object rules | Leaning |
| D5 | Canvas framework | Excalidraw; custom (tldraw excluded by the user, 2026-10-26) | License cost, ink preservation, sync fit | — | Selected: custom (user, 2026-10-27) |
| D6 | Notebook integration | marimo; custom over kernels | Dependency coverage, embedding fit, licensing | marimo | Leaning |
| D7 | Default local model | Gemma 4 E2B or E4B; others | Grounding, abstention, latency, memory on target devices | — | Open |
| D8 | Execution isolation | Containers; gVisor; microVMs; browser Wasm | Escape tests, latency, cost | — | Open |
| D9 | Database deployment boundaries | SQLite per workspace; shared PostgreSQL | Write contention, operations burden | — | Open |
| D10 | Numerical tolerances | Output-specific defaults | Cross-environment verification | — | Open |
| D11 | Initial analytical methods | Deliberately limited set | Pilot demand, review burden | Descriptive and simple comparative first | Leaning |
| D12 | Cleanup thresholds | Per gesture, device, and category | Per-category false-positive rates on real sketches | Conservative defaults, opt-in cleanup | Leaning |
| D13 | Protocol support matrix | MCP versions; Tasks; A2A | Target-client support | — | Open |
| D14 | Signing infrastructure | Workspace keys; external signing | Offline needs, organizational policy | Workspace keys | Leaning |
| D15 | Auto placement limits | Per-batch and per-frame caps | Board readability in real sessions | — | Open |
| D16 | Default onboarding policy | Manual by default; guided Auto opt-in | Usability and trust studies | Manual by default | Leaning |

## Sources

Pages opened on 26 October 2026. Sources cited and checked in v4.0 (Cedar, MCP Tasks, Yjs UndoManager, SLSA, RO-Crate, Web Annotation, Hypothesis, Crossref, GitHub, Microsoft HAX) remain valid and are not repeated.

- [W3C — Shapes Constraint Language (SHACL)](https://www.w3.org/TR/shacl/)
- [PostgreSQL 16 — Transaction Isolation](https://www.postgresql.org/docs/16/transaction-iso.html)
- [y-protocols specification](https://github.com/yjs/y-protocols/blob/master/PROTOCOL.md)
- [W3C — Pointer Events (editor's draft)](https://w3c.github.io/pointerevents/index.html)
- [Kleppmann, Wiggins, van Hardenberg, McGranaghan — Local-First Software (Onward! 2019)](https://www.inkandswitch.com/essay/local-first/local-first.pdf)
- [Liu et al. — Lost in the Middle (TACL 2024)](https://aclanthology.org/2024.tacl-1.9.pdf)
- [McKinnon — Retrieval Quality at Context Limit (Google Research, 2025)](https://research.google/pubs/retrieval-quality-at-context-limit/)
- [Microsoft GraphRAG — Query engine overview](https://microsoft.github.io/graphrag/query/overview/)
- [Splink — probabilistic record linkage](https://pypi.org/project/splink/3.9.3)
