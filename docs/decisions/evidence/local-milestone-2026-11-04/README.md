# Local milestone acceptance pass (T13), 2026-11-04

Scope: plan `docs/plans/local-milestone.md` section 3, run against `main` at `71d6d72`
(PR #20, T8 snapshots, merged). This record covers the **automated** part of T13 only. The
owner device pass, the external-client walkthrough (row 12) and the stock-browser check
(row 17) have not been done yet; they are listed in section 3. Nothing here claims
production readiness. The JSON files next to this README come from the earlier boards
measurement (`measurement-context.json`, source `0ea75f0`) and are not part of this run.

Environment: Windows 11, Node 24.22.1, PostgreSQL 17.11 (disposable server via
`CBOARD_PG_BIN`), Playwright 1.64.1 with its bundled Chromium.

## 1. What ran

| Command | Result |
| --- | --- |
| `npm run format:check && npm run lint && npm run typecheck` | pass |
| `npm run test:isolated` | 51 files, 755/755 tests passed |
| `npm run test:browser` (all Playwright projects) | 133 passed, 2 failed |
| `npm run test:browser -- --grep PERF_dense_2000` (rerun) | 2 failed again |

Both browser failures are `PERF_dense_2000_objects` in the **deferred** ink prototypes
(`excalidraw`, `custom-board` projects): `incremental.durable_save_ms.max` was 141 ms and
152 ms / 104 ms against the 100 ms gate. This is the known Phase 1 exception
(`../phase1-closeout-2026-10-29/README.md`) and the legacy failure recorded in
`measurement-context.json`; the prototypes are off the active path (plan section 0).
Every test in the milestone projects passed: `boards` 19/19, `boards-perf` 4/4,
`graph` 4/4, `web` 7/7, `ink-recovery` 3/3.

## 2. Requirement-to-evidence matrix

Verdicts: **covered** = every clause has an automated assertion; **partial** = the missing
clause is named; **manual** = needs the owner or a real client. Rows 13, 14, 15 and 18 are
deferred by D-13 and were not run.

| # | Verdict | Evidence (test file: test) | Not covered |
| --- | --- | --- | --- |
| 1 | partial | `tests/browser/boards.spec.ts`: an edit in one context appears in the other; unacknowledged and offline edits are sent after reconnect. `tests/integration/board-sync.test.ts`: converges concurrent edits; resyncs after an offline gap; relays presence without persisting it | No browser assertion that a peer's **cursor** is drawn (presence is only checked at the protocol level) |
| 2 | partial | `tests/integration/agent-boards.test.ts`: real PAT MCP board tools; `tests/integration/board-snapshot-mcp.test.ts`: renders the human board as SVG for a `board:read` agent | Real client read (manual, row 12); the dev PAT lacks `board:read`, so the live graph server refused the call |
| 3 | covered | `graph-contributions.test.ts` (real MCP): no `write_human`/`apply_human` tool is listed. `agent-boards.test.ts`: denies human boards in the service and trigger. `tests/integration/whiteboards.test.ts`: rejects agent-authored inserts and agent edits on a human board. `tests/unit/board-policy.test.ts` (Cedar) | — |
| 4 | covered | `board-sync.test.ts`: rejects stale writes with the current element; human tie beats an agent edit. `agent-boards.test.ts`: never changes human-created AI elements | — |
| 4b | covered | `whiteboards.test.ts`: rename/archive, keeps one human board, source boards same project only. `agent-boards.test.ts`: denies cross-project, wrong surface, archived boards, invalid sources | — |
| 4c | covered | `board-sync.test.ts`: acknowledges every batch once; resent elements accepted idempotently. `boards.spec.ts`: unacknowledged edits sent after reconnect | — |
| 5 | covered | `tests/integration/graph-reads.test.ts`: bounds, visibility filtering. `tests/integration/graph-contributions.test.ts`: provenance and revisions | — |
| 6 | covered | `graph-contributions.test.ts`: applies exact content atomically (no human step) | — |
| 7 | covered | `graph-contributions.test.ts`: duplicates, stale revisions, invalid amendments, oversize batches, no partial writes, real MCP | — |
| 8 | partial | `graph-contributions.test.ts`: applies exact content; normalizes stored Unicode | Example-based only; no property test |
| 8b | covered | `tests/browser/graph.spec.ts`: PRD/Research/Plan/Handoff views at 390/834/1440 px; exported Markdown equals `renderView` output; private detail hidden | — |
| 8c | covered | `graph.spec.ts`: no create/edit/delete controls. `tests/integration/graph-access.test.ts`: denies human contribution. `tests/unit/graph-policy.test.ts` | — |
| 8d | partial | `tests/unit/code-context.test.ts`: supersedes missing entities; `tests/integration/code-context-sync.test.ts`: idempotent rerun, per-commit provenance | No assertion that extracted nodes default to **private**; the CLI on this repo was not rerun (the graph import at `1d23256` is the last run) |
| 9 | covered | `graph-contributions.test.ts`: stale revisions rejected; replays without revision changes | — |
| 10 | covered | `graph-access.test.ts`: isolates public readers, never returns private titles. `tests/integration/board-http.test.ts`, `board-sync.test.ts`, `board-snapshot-mcp.test.ts`, `agent-boards.test.ts`: anonymous public reads only | — |
| 11 | covered | `graph-access.test.ts`: grant/token revocation and expiry on each request. `board-sync.test.ts`: revocation pushed to idle sockets | — |
| 12 | manual | — | Codex CLI, Cursor, VS Code each connect and call one read and one permitted write; Claude Code check deferred by the owner |
| 16 | partial | `boards.spec.ts`: phone 390, tablet 820, desktop 1440 with no horizontal scroll, axe checks. `graph.spec.ts`: three widths | Touch/pen drawing on a real phone and tablet (owner) |
| 17 | manual | — | Stock-browser check on a machine without dev tooling (owner) |
| 19 | partial | `graph.spec.ts`: renders seeded graph, node details with provenance, layer toggle, derivation filter, anonymous read-only, live polling | Node selection is through the keyboard list, not a canvas tap; legend, per-type shapes and visible `contradicts` edges are not asserted; pinch/pan is manual |

## 3. Remaining for T13

Owner and real-client checks:

1. Device pass on one real phone and one tablet: draw by touch and pen on a human board
   and pan/pinch the graph view (rows 16, 19).
2. External clients: Codex CLI, Cursor and VS Code each connect to `/mcp` and call one
   read and one permitted write (row 12). Issue a PAT with `board:read` so row 2 can be
   checked live. The Claude Code check stays deferred.
3. A stock browser on another device opens the site (row 17).

Automated gaps that could be closed:

- Row 1: a Playwright assertion that a remote cursor appears.
- Row 8: a property test over random valid contributions (applied equals submitted).
- Row 8d: assert extracted nodes are private by default.
- Row 19: assert the legend, distinct shapes per type and a rendered `contradicts` edge.

Known exception carried forward: `PERF_dense_2000_objects` in the deferred prototypes.
