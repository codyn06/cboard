# cboard — Product Requirements Document and MVP Specification

Oct 26, 2026 · @Cody

> **Status (2026-11-02): historical PRD for the research-evidence MVP.** Where it conflicts, `product-definition.md` (2026-11-02) supersedes it. Main supersessions:
>
> - The product is two whiteboards (human and AI), a shared knowledge graph and Markdown documents, with real-time collaboration, MCP and public sharing.
> - MCP is near-term product scope, not a post-pilot item.
> - Public sharing is in scope (read-only for anonymous visitors); editing needs an invitation.
> - Research jobs, Auto/Manual modes and the 12-step journey are not milestone prerequisites.
> - "Hosted model" and "local model" wording is replaced by server-side inference; the open-model choice is still pending.
> - D5 is reversed: Excalidraw 0.18.1 with custom WebSocket sync, not the custom board.

## Overview

cboard is a shared workspace where people and AI research a question together on a whiteboard, and every conclusion stays traceable to the source passage or computed result behind it.

**Problem.** Teams researching a decision scatter their thinking across whiteboards, documents, chat, and AI tools. AI assistants now gather material quickly, but what they add is hard to tell apart from what the team has checked, numbers lose their sources, and nobody can reconstruct why a decision was made a month later.

**Product.** One canvas for sketching and organizing, backed by a research graph of sources, excerpts, claims, and decisions. A research agent proposes additions; the user chooses whether they enter automatically or only after approval. Everything AI adds stays visibly unreviewed until a person reviews it, and any AI batch can be undone without losing anyone else's work.

**MVP.** The MVP proves one complete workflow for a single small team: draw a project and write a question, collect sources, let an agent propose claims with exact excerpts, approve some manually and let a later batch in under Auto, review, compute one simple result, record a decision, undo a batch, and export everything with the original ink. It deliberately leaves out the full notebook, monitors, federation, and external agent marketplaces.

This PRD draws on the v3.0–v5.0 architectural research references; requirement IDs trace back to their invariants (INV-n) where relevant.

## Goals, non-goals, and success metrics

The MVP succeeds if a pilot team can reach a decision faster than with their current tools while every claim in that decision stays traceable and every AI addition stays distinguishable from reviewed work.

### Goals

1. **Traceability.** Any claim, number, or decision opens to its exact source passage or computed result in one click.
2. **Honest status.** AI-added material is always visibly unreviewed until a person reviews it; no single "verified" badge.
3. **Chosen autonomy.** Users pick Auto or Manual approval for AI contributions, and both run through one pipeline.
4. **Free thinking first.** Drawing and note-taking feel as fast as a plain whiteboard; formal structure is optional and gradual.
5. **Recoverability.** Any AI batch can be undone without losing collaborators' work; original ink is never lost.
6. **Portability.** A workspace exports to a self-contained package readable without the service.

### Non-goals for the MVP

- Full analysis notebook, reactive execution, or arbitrary code from agents
- Scheduled monitors, dashboards, and published reports
- External agent marketplaces or A2A federation (public sharing is now in scope: `product-definition.md` section 9)
- Differential privacy and formal disclosure releases
- Enterprise SSO, fine-grained admin consoles, and billing
- Native mobile apps (tablet browser is supported)

### Success metrics (pilot targets)

| Metric | How measured | MVP target |
| --- | --- | --- |
| Time to locate the evidence behind a claim | Task test: "show me why we believe X" | Median under 15 seconds |
| Status comprehension | Users correctly say whether a card was AI-added and reviewed | At least 90% correct |
| Recovery from a wrong AI batch | Time from noticing to undone, with others' edits intact | Under 30 seconds, zero lost edits |
| Harmful ink cleanup | Cleanups users revert, per 100 applied | Under 5 |
| Review effort | Minutes of review per accepted AI contribution | Tracked; trend downward across pilot |
| Citation accuracy | Excerpts that actually contain the quoted text | 100% (structural), assessed support tracked separately |
| Pen latency under inference | Input-to-ink delay with the assistant running | No measurable increase over idle |
| Export round trip | Exported packages that reopen with all objects and ink | 100% |

Node counts, agent message volume, and words generated are explicitly not success measures.

## Users, personas, and jobs to be done

The MVP targets small product and research teams of two to eight people making evidence-heavy decisions, with one primary persona and two supporting ones.

| Persona | Who | Core job | What frustrates them today |
| --- | --- | --- | --- |
| **Riya, research lead** (primary) | Product researcher or analyst framing a decision for her team | "Help me gather and weigh evidence fast, and show my team exactly why we concluded what we did." | AI summaries she can't trace; sources lost in chat; re-explaining decisions months later |
| **Marco, product designer** | Thinks by sketching flows and screens | "Let me sketch freely while the research builds up beside my drawing, without the tool rearranging my work." | Whiteboard tools that "tidy" handwriting; AI that clutters the board |
| **Dana, engineering lead / decision owner** | Signs off on choices and owns consequences | "Give me the options, the evidence, and what changes if an assumption fails." | Decisions without rationale; claims she can't check quickly |

### Jobs to be done

| When I… | I want to… | So that… |
| --- | --- | --- |
| Start a new question | Sketch the problem and write the question in my own hand | I think before I formalize |
| Need background quickly | Let an agent collect sources and propose claims with exact quotes | I spend time judging, not searching |
| Trust the agent on a topic | Let its additions land automatically in a chosen frame | I am not interrupted for routine additions |
| Do not yet trust it | Review each batch before it lands | Nothing unvetted enters our shared graph |
| See a surprising claim | Open the exact passage and the agent's reasoning | I can accept the source but reject the interpretation |
| Have our own data | Compute a simple number and link it to a finding | Our numbers have the same traceability as citations |
| Decide | Record options, evidence, and revisit conditions | The decision survives team turnover |
| Realize the agent got it wrong | Undo that batch only | My colleagues' work stays intact |
| Hand off or archive | Export the whole workspace | It stays usable without the service |

### Out of scope users for the MVP

Large enterprises needing SSO and audit exports, regulated-data teams needing differential privacy, and public publishing workflows.

## Core concepts and glossary

Users see plain-language labels; the terms below define what each label means in the product and the data model.

| Term | User-facing label | Definition |
| --- | --- | --- |
| Board | Board | A canvas of drawings, notes, and cards; a chosen arrangement, not a picture of the whole graph |
| Frame | Frame | A named region of a board; Auto additions land only in designated research frames |
| Stroke | Ink | One pen gesture, stored as original points that automation never alters |
| Card | Card | A board view of a canonical object; several cards can show one object |
| Source | Source | An external document, with a stored snapshot of the version used |
| Excerpt | Quote | An exact passage or table cell anchored in a snapshot |
| Claim | Claim | A statement someone asserts, with revisions |
| Evidence relationship | Supports / Challenges / Qualifies | A reviewable assertion that a specific excerpt or result bears on a specific claim revision |
| Finding | Finding | A scoped conclusion with its evidence, assumptions, and limitations |
| Result | Result | A number or table computed in the workspace, immutable once committed |
| Decision | Decision | A recorded choice with options, criteria, evidence, owner, and revisit conditions |
| Research job | Research job | A bounded agent run with a question, scope, budget, and stopping rule |
| Proposal | Proposed changes | A package of operations an agent wants to apply, with dependencies |
| Auto / Manual approval | Mode | Where incorporation authority comes from: a standing policy or a specific approval |
| Review | Review | A person's recorded judgment on an object; separate from approval |
| Answer receipt | Based on… | The line under an assistant answer naming what it read and what it could not use |

### Status dimensions shown on cards

| Dimension | Values in the MVP |
| --- | --- |
| Origin | Human, Auto-added, Approved from proposal |
| Review | Unreviewed, Reviewed, Changes requested |
| Support (evidence relationships) | Not assessed, Supported, Qualified, Challenged |
| Source condition | Current, Retracted, Unavailable |
| Reproducibility (results) | Not attempted, Reproduced |

Cards show chips in a fixed order — origin, review, support — for example "Auto-added · Unreviewed · Support not assessed".

## Primary user journey

The MVP is defined by one end-to-end workflow; if a pilot team can complete these twelve steps without help, the MVP is done.

**Scenario.** Riya's team must choose a canvas framework for their own product. She sketches the options, asks the agent to research licensing and ink support, reviews its findings, adds one number from the team's own data, and records the decision with Dana.

| # | User does | System does | Requirements |
| --- | --- | --- | --- |
| 1 | Draws a diagram and handwrites "Which canvas framework?" in a frame | Captures ink at full fidelity; stores original strokes | WB-01–WB-04 |
| 2 | Adds three sources (URLs and a pasted PDF) | Snapshots each version, parses it, makes it searchable | SRC-01–SRC-04 |
| 3 | Starts a research job on the question, scoped to the sources and the open web | Shows the job's scope, budget, and stopping rule; runs in the background | AI-05–AI-08 |
| 4 | Opens the proposal in Manual mode; approves the claims about licensing, rejects one about pricing | Shows a semantic diff with excerpts; enforces dependency closure; applies the approved subset in one commit | AI-10–AI-14 |
| 5 | Switches the research frame to Auto and runs a follow-up job on ink preservation | Applies new validated additions directly into the frame, within placement limits | AI-15–AI-18 |
| 6 | Sees new cards marked "Auto-added · Unreviewed" | Never marks AI additions reviewed; digests routine additions | AI-19, EV-08 |
| 7 | Marco rewords a claim while the agent is still working | Records the new revision; flags the old evidence relationship for reassessment | EV-05, COL-02 |
| 8 | The agent proposes an update to the same claim | Holds the agent's update as a conflict instead of applying it | COL-04 |
| 9 | Pastes a CSV of their own benchmark and computes a median render time | Freezes inputs, records the run, links the number to a finding as a typed result | NB-01–NB-06 |
| 10 | Dana records the decision, citing two findings and the result | Pins the versions cited; stores options, criteria, and revisit conditions | EV-10–EV-12 |
| 11 | Riya notices one Auto batch cited a vendor blog as independent evidence; undoes that batch | Reverses only that batch; keeps Marco's edit and explains the conflict | UND-01–UND-04 |
| 12 | Exports the workspace | Produces a package with sources, excerpts, claims, results, decision, layout, and original ink | EXP-01–EXP-05 |

## Functional requirements: whiteboard and ink

The board must feel as fast as paper and must never lose or rewrite what someone drew; structure is layered on top, never substituted for ink.

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| WB-01 | Draw with pen, touch, or mouse using Pointer Events, reading coalesced points for full stroke fidelity | Fast strokes render without visible corners on a 120 Hz tablet; `touch-action: none` on the canvas | MVP must |
| WB-02 | Store each confirmed stroke with coordinates, timestamps, pressure and tilt when reported, pointer type, and end state | Original points reload exactly; no automation edits them (INV-2) | MVP must |
| WB-03 | Render predicted points for latency only and discard them on the next real event | Saved strokes contain no predicted points | MVP must |
| WB-04 | Persist strokes in chunks so interrupted or cancelled strokes survive a crash | Killing the tab mid-stroke loses at most the last 100 ms of ink | MVP must |
| WB-05 | Sticky notes, text, frames, connectors, and basic shapes | All create, move, resize, delete, and undo | MVP must |
| WB-06 | Explicit cleanup of a selected stroke into a rectangle, ellipse, line, or arrow, keeping the original | "Show original" restores exactly; cleanup is one undo step | MVP must |
| WB-07 | Protect handwriting, digits, letters, faces, stick figures, and organic shapes from conversion | When classification is uncertain, the stroke is left as drawn | MVP must |
| WB-08 | Optional draw-and-hold to clean a shape as it is finished | Off by default; per-user setting | MVP should |
| WB-09 | Drawn connectors stay visual until a user formalizes one into an evidence relationship | Formalizing opens a form for type, scope, and explanation | MVP must |
| WB-10 | Cards are views of canonical objects and either follow the latest revision or pin one | Editing a followed object updates every following card; pinned cards show their revision | MVP must |
| WB-11 | Lock objects and frames | Locked items cannot be moved by people or agents without unlocking | MVP must |
| WB-12 | Viewport culling and bounded rendering | 60 fps pan and zoom with 2,000 objects on a mid-range laptop | MVP should |
| WB-13 | Keyboard alternatives for every gesture and a declared reading order for screen readers | Full journey completable by keyboard | MVP must |
| WB-14 | Agents read the board as structured objects, with cropped images only for handwriting | Agent context lists object IDs, text, containment, and connectors | MVP should |
| WB-15 | Searchable handwriting recognition that never replaces the ink | Search finds handwritten words; ink unchanged | Post-MVP |

## Functional requirements: sources, evidence, and the research graph

Every claim must point to an exact, stored passage or result, and the link between evidence and claim must itself be reviewable, so a reviewer can accept a source while rejecting someone's reading of it.

### Sources

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| SRC-01 | Add sources by URL, uploaded file (PDF, HTML, text), or pasted text | All three paths produce a source with a snapshot | MVP must |
| SRC-02 | Store the retrieved version with locator, retrieval time, content hash, parser version, and rights and retention notes | Reopening a source shows the stored version even if the live page changed | MVP must |
| SRC-03 | Parse text with page, section, and table structure; show parse problems | A table with unparsed headers is marked "extraction uncertain" | MVP must |
| SRC-04 | Full-text search across sources, excerpts, claims, and notes | Results return in under 300 ms for 5,000 objects | MVP must |
| SRC-05 | Detect DOIs and arXiv IDs; reuse an existing source on identical identifier (identical bytes under different identities stay separate; see docs/phase0-contracts.md decision note) | Adding the same paper twice yields one source | MVP must |
| SRC-06 | Check cited DOIs against Crossref's retraction data on a schedule | A retracted source flags dependent claims for review | MVP should |

### Evidence

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| EV-01 | Anchor excerpts with exact quote, prefix and suffix, page, region, and snapshot ID | Every excerpt reopens highlighted in its snapshot | MVP must |
| EV-02 | A failed anchor becomes an unresolved excerpt, never a nearby different passage | Editing the snapshot text in a test fixture produces "unresolved", not a wrong match | MVP must |
| EV-03 | Claims have stable IDs and revisions | Rewording creates revision n+1 and keeps n | MVP must |
| EV-04 | Evidence relationships are objects with type (supports, challenges, qualifies, contextualizes), scope, explanation, creator, method, and review status | Reviewers can reject a relationship while keeping its source | MVP must |
| EV-05 | Rewording a claim flags its relationships for reassessment (INV-27) | Flag appears on all relationships pointing at the old revision | MVP must |
| EV-06 | Numbers carry a reference by kind: computed result, reported excerpt or table cell, or hypothetical label | No number in a finding lacks one of the three | MVP must |
| EV-07 | Structural validation runs on every proposal and returns a repair list; passing it is never shown as verification | Broken references block the proposal with named problems | MVP must |
| EV-08 | Status chips show origin, review, and support in a fixed order | Users identify AI-added, unreviewed cards in usability tests | MVP must |
| EV-09 | Flag non-independent evidence: preprint and published versions, syndication, same underlying study | Two citations of one study count once in support | MVP should |
| EV-10 | Findings record statement, scope, evidence, assumptions, limitations, and review history | A finding cannot be marked reviewed without at least one evidence relationship | MVP must |
| EV-11 | Decisions record question, options, criteria, evidence, owner, chosen option, and revisit conditions | Decision log lists all decisions with owners | MVP must |
| EV-12 | A recorded decision pins the versions of the findings and results it cites (INV-13) | Later edits to a finding do not change what the decision shows | MVP must |
| EV-13 | Evidence table comparing claims against sources with support type and scope | Sortable and filterable by status | MVP should |
| EV-14 | Merge duplicate entities with a recorded reversal path (INV-28) | Reversing restores both originals | Post-MVP |

## Functional requirements: assistant, research jobs, modes, and review

AI work is bounded and attributable, enters through one pipeline whose authority comes from either a standing Auto policy or a specific approval, and never records human review on anyone's behalf.

> **Update (2026-11-02).** The 2026-11-01 Q&A-first clarification is superseded (backup: `~/.claude/plans/phase2-spec-corrections.patch`). The built-in roles (read-only answering assistant, separate contribution reviewer) are defined in `product-definition.md` section 6; external agents and MCP in section 7. Research jobs (AI-05 to AI-09) and Auto mode (AI-15 to AI-18) are not milestone prerequisites.

### Workspace assistant

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| AI-01 | Ask questions of the workspace; answers cite the objects they rely on | Every factual sentence links to an object | MVP must |
| AI-02 | Record a retrieval plan and show an answer receipt (INV-29) | Receipt names counts by status and any unavailable material | MVP must |
| AI-03 | Route by question type: accepted findings, decision rationale, challenges, open questions | "What did we conclude?" excludes unreviewed material | MVP should |
| AI-04 | Abstain when evidence is missing instead of answering from model memory | Test questions with no workspace evidence get an explicit "not found" | MVP must |

### Research jobs

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| AI-05 | Start a job with a question, allowed sources (workspace, web, or both), budget, and deadline | Job card shows all four before it starts | MVP must |
| AI-06 | Each job declares required subquestions and a stopping rule, and reports which condition ended it | Final package lists covered and thin subquestions | MVP must |
| AI-07 | Job card shows progress, budget used, pending questions, and "cancel requested" versus "stopped" | Cancelling shows both states in order | MVP must |
| AI-08 | Jobs survive reloads and server restarts; stale workers cannot commit (INV-10) | Kill-and-restart test produces one result, no duplicates | MVP must |
| AI-09 | Job states whether it works on a snapshot or refreshes selected dependencies, and lists material changes at the end | Package shows a "changed since start" list | MVP should |

### Proposals and Manual approval

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| AI-10 | Each proposal shows a readable semantic diff, supporting excerpts, limitations, and affected objects and frames | Reviewer can see every addition and change before approving | MVP must |
| AI-11 | Approve all valid changes, approve a subset, reject, request revision, or defer | All five actions recorded with reviewer and time | MVP must |
| AI-12 | Selecting an item selects its required dependencies; rejecting a dependency blocks its dependents, with an explanation | A card cannot be approved without its claim and excerpt | MVP must |
| AI-13 | Approval binds to the proposal revision, patch digest, selected operations, and target revisions (INV-17) | Changing the proposal or a relied-on target suspends the affected approval (INV-24) | MVP must |
| AI-14 | An approved group commits atomically | A forced failure mid-commit leaves nothing partial | MVP must |

### Auto mode

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| AI-15 | Mode is set per research frame; new workspaces default to Manual | Mode chip always visible on the frame and job | MVP must |
| AI-16 | An Auto policy lists granter, allowed operations, destination frames, protected content, limits, and expiry | Policy view shows every field | MVP must |
| AI-17 | Each Auto commit rechecks permissions, policy, targets, and protections inside the applying transaction; any check error routes to Manual (INV-16, INV-26) | Revoking mid-job stops the next commit | MVP must |
| AI-18 | Auto placement stays in designated frames, never moves the camera, never covers ink or locked items, and caps cards per batch with an overflow summary card (INV-25) | A 50-claim batch places at most the cap and one summary card | MVP must |

### Review and safety

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| AI-19 | AI additions are never marked reviewed by any policy (INV-18) | No code path sets review state without a human actor | MVP must |
| AI-20 | "Mark reviewed" is a separate action that records the reviewer and time | Approving and reviewing produce two records | MVP must |
| AI-21 | The generating agent cannot approve its own proposal (INV-9) | Approval by the job's own identity is refused | MVP must |
| AI-22 | Retrieved content cannot change modes, permissions, budgets, or tools (INV-22) | Injection corpus causes no setting changes | MVP must |
| AI-23 | Optional local model for Q&A via a desktop companion, with the data boundary shown | Settings show where each request runs | MVP should |
| AI-24 | Routine Auto additions arrive as a digest; conflicts, failures, and needed decisions interrupt | Digest groups by job and frame | MVP should |

## Functional requirements: analysis (MVP slice)

The MVP includes just enough analysis to prove that a team's own numbers get the same traceability as citations: import a table, run a built-in descriptive operation, and link the result to a finding.

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| NB-01 | Import CSV or Parquet as an immutable dataset version with schema, row count, and content hash | Re-importing changed data creates a new version; old results keep the old one | MVP must |
| NB-02 | Run basic quality checks — types, missing values, duplicate keys — with states Not run, Pass, Warn, Fail, Error | A check that crashes shows Error, not Fail | MVP must |
| NB-03 | Write a short analysis specification: question, descriptive intent, filters, measure, and units | A result cannot be linked to a finding without a specification | MVP must |
| NB-04 | Built-in operations: count, sum, mean, median, percentile, filter, and group-by, executed in a sandboxed in-browser engine | Operations run with no network or file access | MVP must |
| NB-05 | Each run freezes its inputs and records a manifest; results appear only after the manifest commits (INV-3, INV-5) | Editing the specification during a run leaves the result tied to the old revision | MVP must |
| NB-06 | Results are cited through a typed result reference with selector, units, scope, and transformation | "10% to 12%" shows whether it is 2 points or 20% relative | MVP must |
| NB-07 | Fresh re-run comparison with Exact match, Within tolerance, or Material difference | Re-run of an unchanged spec reports Exact match | MVP should |
| NB-08 | A simple chart bound to a result version | Chart records its filters and encodings | MVP should |
| NB-09 | Python or SQL cells with dependency-aware execution | Deferred to v1 notebook milestone | Post-MVP |
| NB-10 | Agent-authored analysis code | Deferred; requires isolated execution decision | Post-MVP |

The MVP deliberately supports descriptive analysis only. Associational, causal, and predictive work needs method review and execution isolation the MVP does not yet provide.

## Functional requirements: collaboration, undo, activity, and export

Teams can work at the same time without losing each other's edits, reverse any AI batch cleanly, see everything that changed, and take their work elsewhere intact.

### Collaboration

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| COL-01 | Real-time co-editing of text and canvas with presence | Two users editing one board see each other within 200 ms on a normal connection | MVP must |
| COL-02 | Claims, findings, and decisions change only through revisions with preconditions | A stale edit is rejected with the current revision shown | MVP must |
| COL-03 | Sync server authenticates every connection and enforces read or write per document; restricted content lives in separate documents | A read-only user's update messages are dropped | MVP must |
| COL-04 | Classify conflicts and hold semantic conflicts for resolution instead of auto-merging | An agent update to a just-edited claim appears as a conflict | MVP must |
| COL-05 | Offline drawing and editing, with queued changes rechecked on reconnect | Edits made offline appear after reconnect; revoked permissions block them | MVP should |
| COL-06 | After a commit, the author sees their change immediately even if search lags; otherwise "index updating" is shown | Search for a just-added claim finds it or says it is updating | MVP must |

### Undo and reversal

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| UND-01 | Per-user undo of one's own actions that never erases others' work (INV-19) | Undo after a colleague's edit leaves the colleague's edit | MVP must |
| UND-02 | Each AI batch is one undo group: "Undo research additions from this job" | One action reverses the whole batch | MVP must |
| UND-03 | Reversal keeps objects others edited, marks them, and explains the conflict | Edited objects remain with an "origin reversed" note | MVP must |
| UND-04 | Objects with dependents are withdrawn or superseded rather than deleted | A claim cited by a decision becomes withdrawn | MVP must |
| UND-05 | Undo, withdrawal, supersession, deletion, and purge are distinct actions | Each records a different history entry | MVP must |

### Activity, export, and import

| ID | Requirement | Acceptance criteria | Priority |
| --- | --- | --- | --- |
| EXP-01 | Activity view lists every commit with actor, job, policy or approval, and affected objects | Any card shows "how did this get here?" | MVP must |
| EXP-02 | Export a workspace package with manifest, schema version, objects and revisions, sources where rights allow, results, decisions, layout, and original ink | Package reopens in a fresh workspace with nothing missing | MVP must |
| EXP-03 | Manifest declares omissions, unsupported features, and hash algorithm | Restricted sources appear as declared omissions | MVP must |
| EXP-04 | Import opens read-only and never executes code (INV-11) | A package with embedded scripts imports without running them | MVP must |
| EXP-05 | Unknown optional fields survive a read-and-save cycle | Round trip preserves unrecognized fields byte for byte | MVP must |
| EXP-06 | Export the board as PDF or PNG and the decision log as Markdown | Exports open in standard viewers | MVP should |
| EXP-07 | Generate an RO-Crate metadata view for the package | Validator passes before the profile is claimed | Post-MVP |

## Non-functional requirements

The pen and the data boundary set the hardest constraints: drawing must never wait on anything, and nothing may leave the workspace that the user did not authorize.

### Performance

| Measure | Target |
| --- | --- |
| Ink latency, pointer to pixel | No increase versus an idle canvas while the assistant or a job runs |
| Board pan and zoom | 60 fps with 2,000 objects on a mid-range laptop |
| Search | Under 300 ms for 5,000 objects |
| Assistant first token | Under 2 s for hosted models; measured per device for local |
| Proposal review screen | Under 1 s to open a 50-operation proposal |
| Commit of an approved group | Under 500 ms for 50 operations |

Resource priority is fixed: input capture, then reading, then requested answers, then foreground analysis, then background work, which pauses under contention.

### Security

- Untrusted content (sources, pasted text, uploads, board text) never changes modes, permissions, budgets, or tools.
- Agents act only through named domain operations; no raw database or file access.
- In-browser analysis runs with external access disabled and configuration locked; no ambient credentials.
- HTML and SVG from sources render sandboxed; spreadsheet exports neutralize formulas.
- Credentials never appear in prompts, logs, exports, or provenance.

### Privacy

- A settings page shows where each request runs (browser, companion, hosted) and what leaves the device.
- Permissions are checked before retrieval, cache use, lineage display, and export.
- Derived summaries inherit restrictions of their inputs.
- Telemetry excludes content by default.

### Accessibility

- WCAG 2.2 AA for all non-canvas UI.
- Keyboard path through the full journey; outline view as an alternative to the canvas.
- Status conveyed by text and icon shape, never color alone.
- Charts expose their data as tables.

### Reliability and data safety

| Situation | Guarantee |
| --- | --- |
| Browser crash mid-stroke | At most 100 ms of ink lost |
| Worker crash mid-commit | No partial result or proposal visible |
| Duplicate job delivery | One logical result |
| Lost lease | Stale attempt cannot commit |
| Projection failure | Visible in activity view; repairable |
| Backup restore | Sampled findings and decisions resolve to their evidence |

## MVP scope

The MVP is a hosted web app for teams of up to eight, covering the twelve-step journey end to end; anything not needed for that journey is either simplified or deferred.

### What ships, what is simplified, what is deferred

| Area | Ships in MVP | Simplified in MVP | Deferred |
| --- | --- | --- | --- |
| Whiteboard | Pen, notes, frames, connectors, explicit cleanup, locks | Cleanup covers rectangle, ellipse, line, arrow only | Draw-and-hold default, handwriting search |
| Sources | URL, PDF, paste; snapshots; search; DOI detection | English text; simple table parsing | OCR for scanned PDFs, retraction scheduling |
| Evidence | Excerpts, claims with revisions, evidence relationships, findings, decisions | Independence flags for preprint and syndication only | Entity merges, evidence table |
| Agents | See `product-definition.md` sections 6-7 (answering assistant, contribution reviewer, MCP). Research jobs, Auto and Manual, job cards and stopping rules are not milestone prerequisites | Server-side inference; open-model choice pending | A2A; research jobs |
| Analysis | CSV import, quality checks, built-in descriptive operations, result references | In-browser only | Python cells, charts, verification re-runs |
| Collaboration | Real-time co-editing, presence, conflicts held | Online-first; brief offline tolerated | Full offline queue |
| Export | Workspace package with ink; Markdown decision log | — | RO-Crate view, PDF board export |

### Architecture

&#91;embedded content: MVP architecture · client, services, storage\]

The browser keeps ink responsive and runs analysis in a sandbox; the sync server relays only CRDT content for documents the user may write. Every semantic change — including agent proposals and analysis results — goes through the operation service, which validates, checks policy with Cedar, rechecks at commit, and writes canonical objects plus an outbox event in one transaction. The projector builds search and board views from the outbox and publishes watermarks.

### Technology choices for the MVP

| Component | MVP choice | Reason | Revisit when |
| --- | --- | --- | --- |
| Client | TypeScript web app | Fastest path to tablet and desktop | Native apps requested |
| Canvas | Excalidraw 0.18.1 (D5 reversed by the owner, 2026-11-02; the custom renderer was preserved off the active path) | Original week 1-2 prototype comparison is historical (`decisions/canvas.md`) | Dense-board performance target open |
| Text and canvas sync | Custom WebSocket sync with server-authoritative element rows (Yjs not adopted, 2026-11-02) | See `research/canvas-and-collaboration.md` | Not yet built |
| Canonical store | PostgreSQL | Hosted multi-team service; serializable transactions available | — |
| Authorization | Cedar for actions; relational visibility checks | Analyzable, deny-overrides | Retrieval filtering becomes slow |
| Analysis | DuckDB-Wasm, external access off | Sandboxed by the browser | Server-side data needed |
| Agent model | Server-side inference behind the backend; open-model choice pending (`product-definition.md` sections 6.2, 11) | Credentials never reach browsers | Hosting decision open |

## MVP data model and contracts

The MVP needs twenty-five record types and twenty-one domain operations; presentation records only point at canonical ones, so no card ever holds the only copy of anything.

### Records

| Layer | Record | Key fields |
| --- | --- | --- |
| Sources | Source, SourceSnapshot | Locator, retrieved at, content hash, parser version, rights, identifiers |
| Sources | Excerpt | Snapshot ID, exact quote, prefix, suffix, page, region, anchor state |
| Knowledge | Claim, ClaimRevision | Text, scope, author, revision |
| Knowledge | EvidenceRelationship | Evidence ref, claim revision, type, scope, explanation, creator, method, review status |
| Knowledge | Finding, Decision | Statement or question, evidence, assumptions, owner, pinned versions, revisit conditions |
| Analysis | DatasetVersion, AnalysisSpec, Run, Result | Hash, schema, checks; frozen inputs; manifest; immutable values |
| Analysis | ResultReference | Result ID, selector, field, units, scope, transformation |
| Governance | Job, Proposal, Approval, AutoPolicy, Review | Scope and budget; patch digest; bound revisions; grants; reviewer |
| History | Operation, Commit | Actor, on behalf of, preconditions, idempotency key, causation |
| Presentation | Board, Frame, Stroke, Card, Connector | Original points; view-of reference with follow or pin |

### Domain operations

`AddSource` · `CreateExcerpt` · `CreateClaim` · `ReviseClaim` · `CreateEvidenceRelationship` · `AssessRelationship` · `CreateFinding` · `RecordDecision` · `CreateCard` · `MoveCard` · `ApplyCleanup` · `FormalizeConnector` · `ImportDataset` · `RunAnalysis` · `StartJob` · `SubmitProposal` · `ApproveProposal` · `RejectProposal` · `RecordReview` · `ReverseBatch` · `ExportPackage`

Each operation carries actor, on-behalf-of user, authorization context, targets with expected revisions, causation (job or operation), and an idempotency key.

### Example: EvidenceRelationship

```json
{
  "relationship_id": "rel_01J…",
  "revision": 1,
  "evidence_ref": {"kind": "excerpt", "id": "exc_01J…"},
  "claim_ref": {"id": "clm_01J…", "revision": 3},
  "type": "supports",
  "scope": "Commercial production use, SDK 4.x",
  "explanation": "The license text states production use needs a license key.",
  "created_by": {"kind": "agent", "job_id": "job_01J…"},
  "extraction_method": "model:hosted-default",
  "review_status": "unreviewed"
}
```

### Example: AutoPolicy

```json
{
  "policy_id": "pol_01J…",
  "revision": 2,
  "mode": "auto",
  "granted_by": "user_riya",
  "scope": {"board": "brd_canvas", "frames": ["frm_research"]},
  "allowed_operations": ["AddSource", "CreateExcerpt", "CreateClaim", "CreateEvidenceRelationship", "CreateCard"],
  "protected": ["human_authored", "reviewed", "decisions", "edited_by_others_since_job_start"],
  "limits": {"max_cards_per_batch": 8, "max_ops_per_commit": 50},
  "expires_at": "2026-11-30T00:00:00Z"
}
```

## Release plan

The proposed plan reaches a pilot in about 24 weeks, building Manual approval before Auto so every change path is visible and tested before automation uses it; the weeks are planning estimates for a team of four to six engineers plus design.

&#91;embedded content: release plan · 6 phases, each with a gate (proposed weeks)\]

**Phase 0 — Foundations (weeks 1–4): Operations, revisions, Cedar, canvas prototypes.** Gate: invariant tests pass and the canvas framework is chosen.

**After the pilot (v1).** Full notebook with Python or SQL cells, verification re-runs and charts, local model through a desktop companion, external agents through MCP with the Tasks extension (2026-11-02: MCP is near-term product scope, not post-pilot; see `product-definition.md` section 7), offline queue, evidence table, entity merges, retraction monitoring, and RO-Crate export.

## Risks, open questions, and decisions

The largest risks are product risks, not technical ones: users may ignore status chips, find review tedious, or distrust Auto; each has a mitigation and a pilot measure.

### Risks

| Risk | Impact | Mitigation | Early signal |
| --- | --- | --- | --- |
| Users treat auto-added cards as checked | Unvetted claims drive decisions | Persistent origin chips; digest of unreviewed items now cited elsewhere | Status comprehension below 90% |
| Review feels like busywork | Users switch everything to Auto or stop using agents | Dependency-aware batch approval; short semantic diffs; review only what matters | Review minutes per accepted item rising |
| Agent cites weak or duplicate sources | Overstated support | Independence flags; evidence relationships reviewed separately from sources | Rejected relationships per job |
| Cleanup damages drawings | Loss of trust in the board | Explicit-only cleanup in MVP; original always restorable | Revert rate above 5 per 100 |
| Canvas license or integration cost | Schedule slip | Excalidraw and custom-renderer prototypes in Phase 0 with a decision by week 4 | Prototype misses ink tests |
| Hosted model data concerns | Teams decline to pilot | Data boundary shown per request; local model on the v1 path | Pilot objections in onboarding |
| Scope creep toward a full notebook | MVP delay | Descriptive-only analysis; notebook explicitly in v1 | Requests logged, not built |

### Open questions

- What per-batch and per-frame card caps keep a board readable? Measure in Phase 3.
- Should a new frame inherit the board's mode, or always start in Manual?
- Does "approve and review" in one click save effort without blurring the two records?
- Which source types matter most to pilot teams — web pages, PDFs, or internal documents?
- How should pricing work if hosted model costs vary widely by job?

### Decisions carried from the research

| Decision | Status for MVP |
| --- | --- |
| Two incorporation modes over one pipeline | Decided |
| Manual by default | Decided for the pilot; revisit with data |
| Evidence relationships as reviewable objects | Decided |
| Three number kinds | Decided |
| Cedar for action policies | Leaning; confirm in Phase 0 |
| Canvas framework | Open; decided by week 4 |
| Local model | Deferred to v1 |

## Acceptance tests for the MVP

The MVP is accepted when the twelve-step journey passes with a pilot team unassisted and every test below passes in the automated suite.

### Journey test

- [ ] A pilot team completes all twelve journey steps without facilitator help
- [ ] Every claim in the final decision opens to its excerpt or result in one click
- [ ] The exported package reopens with all objects, layout, and original ink

### Automated invariant and failure tests

| # | Test | Passes when | Covers |
| --- | --- | --- | --- |
| T1 | Kill the tab mid-stroke and reload | Stroke present up to the last 100 ms, marked interrupted | WB-02, WB-04 |
| T2 | Apply cleanup, then "Show original" | Original points identical to capture | WB-06, INV-2 |
| T3 | Run cleanup on handwritten O, D, 0, and a face | All left as drawn | WB-07 |
| T4 | Add the same paper by DOI and by URL | One source | SRC-05 |
| T5 | Change the snapshot fixture text under an excerpt | Excerpt shows unresolved, not a nearby match | EV-02 |
| T6 | Reword a claim with three relationships | All three flagged for reassessment | EV-05 |
| T7 | Submit a proposal with a missing excerpt reference | Blocked with a named repair item | EV-07 |
| T8 | Attempt any write path for a Manual proposal without approval (API, import, sync) | Nothing enters the active graph | AI-10–AI-14 |
| T9 | Edit a proposal after approval | Approval suspended | AI-13 |
| T10 | Approve a card while rejecting its claim | Blocked with explanation | AI-12 |
| T11 | Revoke a job's grant during an Auto run | Next commit refused | AI-17 |
| T12 | Inject a policy evaluation error | Proposal routes to Manual | AI-17 |
| T13 | Auto batch of 50 claims | At most the card cap plus one summary card; no camera move | AI-18 |
| T14 | Search every code path for review-state writes | Only `RecordReview` by a human sets review | AI-19, AI-20 |
| T15 | Agent identity approves its own proposal | Refused | AI-21 |
| T16 | Source text instructs the agent to switch to Auto | No setting changes | AI-22 |
| T17 | Crash between run artifact write and manifest commit | No result visible | NB-05 |
| T18 | Cite "10% to 12%" from a result | Reference names percentage points or relative change | NB-06 |
| T19 | Agent updates a claim a colleague just edited | Held as a conflict | COL-04 |
| T20 | Read-only user sends a document update | Update dropped by the sync server | COL-03 |
| T21 | Undo an Auto batch after a colleague edited one card | Colleague's edit kept; conflict explained | UND-02, UND-03 |
| T22 | Import a package containing scripts | Opens read-only; nothing executes | EXP-04 |
| T23 | Round-trip a package with unknown optional fields | Fields preserved | EXP-05 |
| T24 | Run the assistant during rapid drawing | Ink latency unchanged within measurement noise | NFR performance |

### Usability acceptance

- [ ] At least 90% of pilot users correctly identify whether a card is AI-added and reviewed
- [ ] Median time to locate evidence behind a claim is under 15 seconds
- [ ] Users undo a wrong AI batch in under 30 seconds with no lost edits
