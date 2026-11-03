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

Production documentation/code import and the saved ten-question SDK transcript
are the next validation step after committing the source snapshot. They must not
be presented as completed until their results are recorded here.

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
