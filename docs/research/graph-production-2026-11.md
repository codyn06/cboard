# Graph-first production slice

Date: 2026-11-03. Branch: `feat/graph-first`. Decisions: D-23–D-25.

## Implemented scope

The production entry point composes the existing evidence API with a PostgreSQL
typed graph, deterministic contribution Reviewer, scoped agent access and stateless
graph MCP. It runs on loopback with the web UI at 5393 and API/MCP at 5394. A
dedicated local cluster was initialized under ignored `.local/postgres`; the old
prototype state and backup were not changed. Migration and seed succeeded, and
`npm run dev:smoke` verified real database health, session minting and legacy reads.

Migrations 004–006 provide project identity/membership, hashed expiring/revocable
PATs and the graph. Humans read only. Agents contribute within the current grant
and delegator rights; extractor grants are restricted to project context. Every
request rechecks authorization, including replay and transactional application.
The Reviewer is internal and cannot be selected by an HTTP client.

Contributions reject whole on schema/registry/size/stale/duplicate conflicts and
retain receipts. Node/edge revisions and provenance are append-only; heads advance
one revision. Duplicate checks include normalized labels/aliases/client keys,
trigram candidates and the final projected contribution state. Contradictory
claims cannot be collapsed by merge. Merge targets must remain active in the final
batch, and incident edges must be explicitly preserved/repointed. Withdrawal
requires a reason and retains prior revisions. Structural application is not
factual verification.

Reads include filters, exact keys/namespaces, directed neighbourhoods, paths,
revision changes and visibility-filtered contribution activity. Pagination and
node/edge/byte budgets are explicit. Search traversal has a 100-seed cap and
reports when the query must be narrowed. Change feeds include lifecycle removal
markers. Repository-derived content is excluded before public search/traversal.

The web UI is read-only: Cytoscape graph, type/layer/derivation toggles, legend,
contradiction highlighting, source details, neighbours and polling. PRD, Research,
Plan and Handoff render from graph data and export their Markdown. The preserved
evidence UI is at `/legacy`. Screenshots were inspected; the mobile filter layout
was corrected after visual review.

Code context reads tracked commit blobs through tree-sitter, not arbitrary local
files. It emits repository/module/file/symbol/config/dependency nodes, relative
imports, and explicitly inferred same-file calls/references/implements. Symbol
bodies are bounded source excerpts, never model summaries. Per-commit changes
revise provenance on nodes and edges; disappeared entities are superseded. Local
receipt markers never substitute for server reconciliation. The documentation
migration reads committed blobs and adapts the reviewed Phase A parser to the
approved acceptance/amendment vocabulary.

## Validation

- Full isolated PostgreSQL suite: **657 tests passed across 42 files**.
- Focused final graph/extractor suite: 25 tests passed, including real HTTP
  reconciliation, same-commit idempotency, namespace isolation, changed edge
  provenance, removed symbols, merge ordering and search traversal continuation.
- Playwright: all 11 graph plus preserved evidence tests passed. Graph layouts
  covered 390, 834 and 1440 px; document export matched generated Markdown;
  anonymous isolation, provenance, filters and contribution polling were exercised.
- Real TS/TSX/JS/JSX grammar parsing and ignored-file/overload regression tests passed.
- Local production startup, migrations, seed and smoke check passed.
- Type checking, lint and formatting passed before the implementation commit. No application
  inference, paid service, model download, global MCP config edit or Claude Code
  restart was performed.

## Real import and idempotency (2026-11-03)

Both importers ran through the authenticated API, as a scoped agent PAT, against
the private dev project `019a4000-0000-7000-8000-000000000011` on the persistent
local cluster. The source was commit `bd81fda` with a clean tracked tree. No graph
table was written directly; the inventory below came from read-only SQL.

| Run                    | Result                                               |
| ---------------------- | ---------------------------------------------------- |
| Docs migration, first  | 3 contributions (digest `c0fb5f76…b124`)             |
| Code sync, first       | 1,793 nodes, 3,422 extracted edges, 30 contributions |
| Docs migration, repeat | **0 contributions**, identical digest                |
| Code sync, repeat      | **0 contributions** at the same commit               |

Earlier history: docs were first imported at `96bfe46` (171 nodes, 162 edges), and
code at `eec9a95` (1,789 nodes, 3,413 edges). The first code repeat failed
atomically with `INVALID_TARGET` on repeated same-ID edge revisions. `bd81fda`
fixes this, and the real repeat at that commit now succeeds.

Graph state after the runs (graph revision 65; 1,965 node heads; 3,589 edge heads):

- Active nodes: 1,793 code, 171 docs, 1 handoff note.
- Active edges: 3,417 code and 162 docs. There are no active edges that duplicate
  another's type, source and target.
- Retained, non-active edge heads: 5 code `imports` edges superseded with the
  reason "Duplicate relationship consolidated with retained provenance". These
  are the duplicate repair: one canonical edge kept and the extra owned edges
  superseded. Also 5 docs edges (2 `qualifies`, 3 `supersedes`) superseded as
  "Absent from repository snapshot". Historical amendments now map to the
  approved scoped `amends` (6 active). Prior revisions remain retained
  (3,925 node and 7,164 edge revisions).
- Every active node and edge head has provenance, and all 3,579 active edge
  provenance locators cite commit `bd81fda`.

Task statuses in the imported documents are planning snapshots. They are not
live implementation status.

## SDK evidence

`evidence/graph-production-2026-11/run.mjs` was rerun after the import. The
results are saved in `mcp-transcript.json`. It is a local MCP SDK client
over loopback with the PAT supplied from the environment, not a Claude Code
session. The ten Phase A questions (Q1–Q10) were answered with bounded read
calls (`query_graph`, `get_graph_node`, `graph_paths`, `graph_activity`,
`graph_changed_since`), and no response was truncated. The handoff and
duplicate submissions replayed their stored receipts. The handoff
`graph-first-production-handoff-v1` was applied at revision 32. The duplicate
`graph-first-production-handoff-duplicate-v1` was returned with
`DUPLICATE_ENTITY` and `SUPERSESSION_REQUIRED`. The graph head did not change.

## Limits and next work

Board waves T2/T4/T5/T7/T8 remain planned, including production Excalidraw/sync,
human-board refusal at those layers and board MCP tools. The preserved prototype
is not that implementation. T3/T11 board policy/tool coverage follows those waves.

Claude Code/model-service validation is deferred by the owner. SDK/MCP evidence
is explicitly labelled; it does not claim a Claude Code, Cursor or VS Code manual
client pass. Real phone/tablet touch/pen validation remains an owner check.
Hosted identity/OAuth, anonymous quotas and hosted repository connection remain
later decisions. No merge into main is authorized.

Type vocabulary and withdrawal authority are settled by D-24/D-25. Before board
delivery, confirm the measurable canvas performance/accessibility targets and
image-upload scope; the current default still includes bounded image uploads.
