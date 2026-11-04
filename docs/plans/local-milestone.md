# Plan: local milestone (whiteboards + MCP + graph contributions)

Status: **graph slice implemented locally; board waves remain planned** (2026-11-03).
Executed graph checks and remaining limits: `../research/graph-production-2026-11.md`.
Requirements: `../product-definition.md`.
Decisions: `../decisions/product-redefinition-2026-11-02.md`. Research: `../research/`.
Task bodies describe the complete milestone, including remaining board and manual
client checks. Imported plan statuses are a source snapshot; agents record current
execution status and handoff contributions in the production graph.

Goal: a locally hosted website where the owner can test a working human whiteboard, a
separate AI whiteboard, real-time collaboration, MCP connections from Claude Code / Codex
CLI / Cursor / VS Code, graph reads and contributions (auto-applied unless conflicting,
conflicts returned to the agent; owner D-14), an interactive visual graph view with node-type toggles and generated read-only document views (D-12, D-15, D-16; humans only view the graph, D-17), an optional code-context extractor CLI (D-18), the
permission boundaries, and usable desktop/tablet/mobile layouts. There is **no answering
assistant and no inference** in the milestone (D-13); the Reviewer is deterministic.

## Graph-first execution order (owner D-23, 2026-11-03)

Execute T1 → graph-only T3 → T6 → T9 → graph-only T11 → T6c → T6b,
then migrate the cboard documentation/code into the production graph and validate.
T2/T4/T5/T7/T8 board work follows this slice. The historical wave headings below
are retained for board planning; this order takes precedence for graph delivery.

Migration 004 now contains project identity and project memberships only, needed
by graph access; 005 contains clients/grants/PATs; 006 contains the typed graph.
T2 board tables move to a later migration. Graph-only T3 depends on T1 and project
identity, **not board tables**. Graph-only T11 depends on T3/T6/T9 and the view
renderer, **not T7**. T6b's web work follows graph MCP and code-context integration.

Vocabulary/withdrawal follow D-24/D-25: `acceptance_criterion`, `tests`, scoped
`amends`, edge-only evidence, retained agent-only withdrawal with a reason.
The Claude Code client/model-service check is deferred by the owner; SDK MCP
evidence does not replace that future client check. No inference enters the app.

## 0. Starting point (verified at `a0d1476`, 2026-11-02)

| Retain | Adapt | Defer (preserved, off active path) | Remove from active path |
| --- | --- | --- | --- |
| PostgreSQL migrations 001–003, role model, isolated test runner [exists] | `workspaces` become projects (add visibility, kind of board) | `prototypes/custom-board`, `prototypes/ink-core`, `packages/ink` (D5 reversed) | Research-job plan and its WIP branch `wip/phase2-research-jobs` (preserved, superseded) |
| Operation service, envelopes, idempotency, Serializable writes [exists] | Proposals/approvals → contribution lifecycle; add `Reviewer` principal | Ingest (`packages/ingest`) and evidence-loop UI panels (kept working, not extended) | Q&A-first Checkpoint A plan; branch `wf/p2qa/checkpoint-a` preserved for reuse of read-only transaction + stub ideas |
| Cedar evaluator [exists] | Policies: agent principals with scopes, `surface` attribute, human-board forbid | Jobs/Auto-policy UI and research journey | — |
| Dev sessions, CSRF, origin guard in `packages/api` [exists] | Mount WebSocket and `/mcp` on the same `node:http` server | Export, analysis notebook | — |
| `apps/web` React/Vite shell [exists] | Replace 760×280 ink panel with Excalidraw boards | — | — |

No code is deleted in this stage. Superseded branches and plans stay preserved.

### Prototype findings to carry over (throwaway prototype, `prototypes/mvp/`)

- Agent-created elements need **server-assigned fractional indices**; otherwise Excalidraw's
  reconcile bumps their versions and clients echo agent elements back as human edits (a real
  bug found in the prototype).
- **Permission changes are pushed to open sockets**, not only checked on the next connect.
- The dev server must **not serve state or secrets** (JSON state file, tokens).
- Agents need a way to put a **text label inside a shape** (bound text) in `apply_ai_board_ops`.
- Owner decisions D-19 (multiple boards; D-22: AI-board sources optional), D-20 (agent control of agent-created elements) and
  D-21 (sync acknowledgements) apply to T2, T4, T5, T7 and T11 below.

## 1. Dependency-ordered tasks

Each task lists affected components, acceptance criteria (AC) and dependencies. Tasks in
the same wave with disjoint scopes may run in parallel worktrees per the repo's
parallel-worktree policy. **Note:** worktree creation currently fails on Windows because
evidence paths exceed MAX_PATH; enabling `core.longpaths` (owner decision) or moving the
deep evidence folders is a prerequisite for parallel worktrees.

### Wave 1: foundations (sequential)

**T1. Local dev composition and startup** — new `apps/server` (entry that wires `Db`,
`OperationService`, `createApiServer`, later WS and MCP), root `npm run dev` (server + Vite),
`npm run dev:seed` (creates owner, editor, viewer users, one private and one public project,
prints dev session links and a PAT), `.env.example`.
AC: from a clean clone with PostgreSQL 17 and documented env vars, `npm run migrate`, `npm run
dev:seed`, `npm run dev` start the site at `http://127.0.0.1:5393` with API on 5394; a
smoke script hits `/v1/session` and `/healthz`. Deps: none.

**T2. Migration 007: boards and board elements (after graph slice)** — project identity
and memberships are already provided by migration 004; retain `projects` (id = workspace_id,
title, visibility `private|public`, owner), `project_members.role` (`owner|admin|editor|viewer`),
`boards.surface` (`human|ai`; D-19: one or more human and zero or more AI boards per
project, new projects get one of each; boards also get `name`, `archived`, `created_by`,
optional `source_board_ids` for AI boards; constraint: at least one non-archived human board per
project), `board_elements`
(board_id, element_id, version, version_nonce, index, is_deleted, data jsonb, author_kind,
author_id, last_human_edit_at, derived_from jsonb, seq), `board_seq`, `board_files`
(content-hash keyed, size/type limits), internal `board_element_log`.
Table names (owner, 2026-11-03): migration 001 already owns legacy Phase-0 `boards` tables, so
007 uses `whiteboards`, `whiteboard_elements`, `whiteboard_seq`, `whiteboard_files` and
`whiteboard_element_log`; docs keep saying "boards". Uploads (owner, 2026-11-03): in scope,
sha256-keyed, png/jpeg/webp/gif only (no SVG), at most 5 MB per file and 50 MB per project.
AC: migration applies in the isolated runner; runtime role cannot UPDATE `surface`; trigger
rejects an agent-authored write to a `human` board row; existing 001–003 tests still pass.
Deps: T1, T6b, T6c (D-23: board work follows the graph slice).

**T3. Principals, grants and tokens (migration 005 + Cedar)** — `agent_clients`,
`agent_grants` (user, project, scopes), `access_tokens` (hashed PAT, grant, expiry,
revoked_at); `Reviewer` and `Anonymous` principal kinds; Cedar schema adds `surface`, scopes,
and `forbid (principal is Agent, action, resource) when { resource.surface == "human" && action != read }`.
AC: unit tests of the policy matrix in `product-definition.md` section 8 (every cell);
revoked token denied on the next request. Deps: T1. Migration 004 provides project
identity/membership before 005; no board tables are required for graph access.

### Wave 2: the boards (parallel: T4 ∥ T5)

**T4. Board sync service** — new `packages/board-sync` (`ws` 8.x): authenticated upgrade
(session cookie + Origin allowlist, or anonymous for public read), `hello{lastSeq}` →
snapshot/delta, per-element accept rule (higher version; exact tie → human wins), each ops
batch acknowledged (per element accepted/rejected plus server seq; D-21) and unacknowledged
elements resent by the client after reconnect, permission changes pushed per connection,
read-only connections' ops dropped and logged, presence messages, server-assigned `seq`, close codes
4400–4499 for auth failures, permission re-check per message batch.
AC: integration tests with two editor sockets + one viewer + one revoked user against
PostgreSQL: concurrent edits converge; viewer updates dropped; revoked user disconnected
within one message; reconnect after 30 s offline resyncs without loss. Deps: T2, T3.

**T5. Excalidraw boards in the web app** — add `@excalidraw/excalidraw` 0.18.1 to `apps/web`;
project page with a board switcher (all non-archived human and AI boards, names, an AI board's source boards) and per-board routes; client binding (batch changed elements every ~40 ms,
apply deltas via `updateScene` + `reconcileElements`); presence cursors; read-only mode for
viewers and anonymous; responsive layout (phone: tabs + full-screen board; tablet; desktop
with side panel). Self-host fonts. Triage `npm audit` advisories with overrides.
AC: Playwright two-context test: edits appear in the other context; viewer cannot edit;
layouts at 390×844, 820×1180 and 1440×900 have no horizontal scroll and usable toolbars.
Canvas gate (owner, 2026-11-03, tiered): Playwright perf spec in headless Chromium at
1440×900 and DPR 1 on the dev host, 3 runs, gate = median of per-run p95, JSON evidence in
`docs/decisions/evidence/local-milestone-<date>/`. 500 elements in view: pan frame interval
p95 ≤ 33 ms and p50 ≤ 17 ms. 2,000 elements, mostly offscreen: pan p95 ≤ 33 ms. 2,000 dense:
recorded, not gated; UI warning above 2,000 elements. Sync: server ack of a ≤ 50-element ops
batch p95 ≤ 150 ms; edit visible in a second context p95 ≤ 500 ms; 0 lost edits over 1,000
synthetic ops. Accessibility: axe-core reports no serious or critical violations on the
non-canvas UI; toolbar and board switcher are keyboard-reachable.
Deps: T4 protocol types (agree first), T1.

### Wave 3: graph, document views, agent writes (parallel: T6 ∥ T7 ∥ T8; T6b and T6c follow T6)

**T6. Typed graph, node type registry and provenance (migration 006 + operations)** —
tables per `research/graph-and-contributions.md` section 4 (`graph_nodes/edges/provenance`,
heads), a **node type and relation registry** with layers (Research, Planning,
Handoff/status, Whiteboard, Project context; vocabulary in `product-definition.md`
section 4), `status`/`superseded` handling and time-stamped superseding for status and
handoff nodes. **No `documents` table and no human edit operations.** Operations
(agent/extractor only, applied through T9): `CreateNode`, `ReviseNode`, `CreateEdge`,
`ReviseEdge`, `MergeNodes`, `WithdrawRecord`. Read module `graph-read` with `queryGraph`
(FTS + `pg_trgm` seeds, type filter, depth <= 2, caps) and `getNode`; a view renderer module
`render-view` (T6b) reads the same data.
AC: integration tests for identity/alias idempotency, contradicting claims preserved,
merge keeps provenance and never deletes, registry rejects unknown types/relations,
bounded traversal caps, visibility filtering in SQL (repo-derived nodes hidden from public
readers by default); no human principal can write a node (Cedar and operation service).
Deps: T3.

**T6b. Graph view and document views (owner D-12, D-15, D-16)** — interactive node-link
view in `apps/web` using
**Cytoscape.js** (chosen: mature, MIT, built-in layouts, pinch/pan/tap touch support, canvas
rendering; observed 2026-11-02 via `npm view`: `cytoscape` 3.34.4, MIT, modified
2026-10-15; alternatives seen: `sigma` 4.0.4 + `graphology` 0.26.0, MIT, WebGL, fewer
built-in layouts; `@xyflow/react` 12.12.1, MIT, aimed at editor-style diagrams. **Re-verify
version and licence at install time.**). Data comes from `queryGraph`/`getNode` (T6). Bounded
rendering: at most ~300 nodes on screen from a query or neighbourhood; tapping a node offers
"expand neighbours". **Per-type and per-layer toggles with a legend; colours and shapes/icons
by type (never colour alone)**; filter by derivation (extracted/inferred/ambiguous);
`contradicts` edges visually highlighted; node tap opens detail with provenance. Read-only
for every viewer: no edit controls. **Document-view pages** "PRD" (Requirements), "Research
summary", "Plan" and "Handoff" render read-only from selected node types, link back to the
nodes, and offer Markdown export.
AC: renders the seeded graph; tap shows detail with provenance; type/layer toggles and
derivation filters work and the legend matches; contradicts edges visible; usable on
tablet/phone via pinch/pan; anonymous public read works; no write controls for anyone; each
view page renders from graph data and its Markdown export matches the rendered content.
Deps: T6, T11, T6c.

**T7. Agent AI-board writes and board reads** — server API used by MCP: `listBoards`, `createAiBoard` (sources optional for agents too, D-22; if given, human boards of the
project), `readBoard(boardId)`
(scene JSON + digest: texts, arrows as edges, frames, reading order, untrusted flags),
`applyAiBoardOps` (per-op `base_version`; stale → current element; refuses human-created
elements but lets agents update/delete agent-created ones even after a human edit (D-20); refuses `surface=human`; provenance from the authenticated principal; broadcast
through T4).
AC: tests: agent edit stale after human edit is rejected with current state; agent with the fresh
version can update its own element after a human edit; agent cannot
delete a human-created element on the AI board; any call naming the human board is
refused at three layers (API, Cedar, DB trigger). Deps: T4.

**T8. Snapshot renderer** — headless Chromium (Playwright already a dev dependency; a runtime
dependency decision is needed for hosted) loading the same Excalidraw build to export SVG
(PNG later). AC: snapshot of a seeded board matches element count; times out cleanly.
Deps: T5. Can slip after milestone exit if time-boxed (SVG via scene JSON digest suffices
for agents).

**T6c. Code-context extractor and CLI (owner D-18)** — new `packages/code-context` and CLI
`npx cboard-context sync --project <id>`. Deterministic extractor using `web-tree-sitter`
(WASM; grammar WASM files per language, starting with TypeScript/JavaScript) producing
repository, directory/module, file, symbol (function/class/type) and config/dependency nodes
and `contains`/`imports`/`calls`/`references`/`implements`/`depends_on` edges. Each has
provenance {repo, commit, path, line range} and derivation `extracted` (AST) or `inferred`
(resolution heuristics); idempotent `client_key` scheme (graph-and-contributions section 4);
snapshot per commit (a later sync marks nodes absent from the new commit as superseded, not
deleted). The CLI runs on a local checkout and submits `submit_contribution`-equivalent
batches through the authenticated API with a PAT (no server credentials, works for
private/local repos). No LLM summaries (D-13). Optional per project. Hosted later: optional
GitHub App connector running the same extractor.
AC: running it on this repo produces repository/module/file/symbol nodes with commit
provenance; a rerun at the same commit is idempotent (no new revisions); a later commit
supersedes removed symbols; resulting nodes are private by default and absent from public
reads; a batch exceeding the size cap is chunked, and a conflicting batch is reported, not
partly applied. Deps: T6, T3, T9, T11 (authenticated contribution API).

### Wave 4: review and MCP

**T9. Contribution lifecycle and Reviewer (owner D-14)** — map contributions onto
`SubmitProposal` with graph patches; deterministic validation (schema, registry,
relationship rules, size, provenance); conflict detection (stale base/expected revision,
duplicate entity by normalized label/alias/`client_key` or `pg_trgm` above the "probable"
threshold, invalid relationship, oversize). No conflict: the `Reviewer` principal applies
it through the existing apply path. Conflict: the whole contribution is REJECTED, nothing
applied, and a machine-readable conflict list is returned to the agent via
`submit_contribution` / `get_contribution_status`; the agent re-reads and resubmits. No
human review queue and no human approval UI at all (no documents, D-16; no human graph
edits, D-17). A validation or policy-evaluation error rejects, never applies.
AC: tests in section 3 rows 6–8. Deps: T6.

**T10. Inference provider seam — DEFERRED (D-13).** Not in the milestone. Future work:
`InferenceProvider` interface with stub and explicit OpenAI-compatible provider; ideas on
branch `wf/p2qa/checkpoint-a`.

**T11. MCP server (graph tools first, board tools after T7)** — `packages/mcp` on `@modelcontextprotocol/server` 2.x +
`@modelcontextprotocol/node` (verify versions at install time), stateless `POST /mcp` on the
API server, Host/Origin validation, PAT bearer auth, anonymous public reads, 401 +
`WWW-Authenticate` only for protected tools, tools per `research/mcp-and-access-control.md`
section 6.2 as revised (`list_projects`, `get_project`, `list_boards`, `read_human_board`,
`render_board_snapshot`, `read_ai_board`, `create_ai_board`, `apply_ai_board_ops`, `query_graph`,
`get_graph_node`, `render_view`, `submit_contribution`, `get_contribution_status`; no
document tools) with explicit annotations, bounded outputs, untrusted-content wrapping.
AC: section 3 rows 2–4, 9–11; real connections from Claude Code, Codex CLI, Cursor and VS
Code recorded in an evidence note. Graph-slice deps: T3, T6, T9; the view renderer
ships with graph reads before the T6b web UI. Board tools later depend on T7.

**T12. Answering assistant — DEFERRED (D-13).** Not in the milestone; revisit when a
solution is found (see `research/models-and-inference.md`).

### Wave 5: milestone validation

**T13. Acceptance pass** — run section 3 end to end; device pass on at least one real phone
and tablet (owner); write `docs/decisions/evidence/local-milestone-<date>/`.

## 2. Necessary dependency and schema changes

| Change | Why |
| --- | --- |
| `@excalidraw/excalidraw` 0.18.1 in `apps/web` (already in the lockfile for the prototype) | Canvas (D5 = A) |
| `ws` 8.x in the server | WebSocket sync on existing `node:http` |
| `@modelcontextprotocol/server` + `@modelcontextprotocol/node` 2.x | MCP Streamable HTTP |
| `cytoscape` (version/licence re-verified at install; 3.34.4 MIT observed 2026-11-02) in `apps/web` | Graph view (T6b, D-12) |
| `web-tree-sitter` (observed 2026-11-02 via `npm view`: 0.27.1, MIT, modified 2026-10-08; re-verify at install) plus per-language grammar WASM files (each grammar's licence to be checked at install) in `packages/code-context` | Code-context extractor (T6c, D-18) |
| Migrations 004 (projects/boards/elements), 005 (principals/grants/tokens), 006 (typed graph and registry; no documents table), `pg_trgm` extension | Requirements in sections 3–8 of the product definition |
| No vector DB, queue, Yjs, Redis or graph database | No demonstrated requirement |

## 3. Milestone acceptance tests (future; none run yet)

| # | Test | Type |
| --- | --- | --- |
| 1 | Two humans edit the human board; changes and cursors appear in the other browser; reconnect after network drop resyncs | Playwright + integration |
| 2 | External agent reads the human board (scene + digest; snapshot if T8 done) | MCP integration + real client |
| 3 | Agent write to the human board is impossible: no tool; direct API call refused; Cedar denies; DB trigger refuses | Integration |
| 4 | Agent and human edit the AI board; stale agent edit rejected with current state; human-created elements untouchable by agents; agent can update its own element after a human edit using the fresh version (D-20) | Integration + MCP |
| 4b | Multi-board permissions (D-19): editor creates/renames/archives human and AI boards; last human board cannot be archived; agent creates an AI board with zero or more source human boards of the project (D-22; invalid sources refused), renames only its own AI boards, cannot create/rename/archive human boards or archive anything | Integration + MCP |
| 4c | Sync acknowledgements (D-21): each ops batch acked per element with seq; a dropped connection mid-batch leaves elements unacknowledged and the client resends them after reconnect with no loss or duplication | Integration |
| 5 | `query_graph`/`get_graph_node` return bounded, visibility-filtered results; contribution creates nodes with provenance | Integration + MCP |
| 6 | Non-conflicting contribution auto-applies via `Reviewer` (no human approval step) | Integration |
| 7 | Conflicting contribution (stale base, duplicate, invalid relation, oversize) is rejected whole with structured conflict details and nothing applied; the agent resubmits and it applies | Integration + MCP |
| 8 | The checker never alters supplied content: applied records equal submitted ones apart from server-assigned IDs/metadata | Unit/property |
| 8b | Document views (D-16): PRD, Research summary, Plan and Handoff render from graph nodes, are read-only for every principal, respect visibility, and export Markdown matching the rendered view | Integration + Playwright |
| 8c | Humans cannot write graph nodes (D-17): no UI control, API call refused, Cedar denies | Integration + Playwright |
| 8d | Code-context (D-18): the CLI on this repo yields repository/module/file/symbol nodes with commit provenance; rerun is idempotent; a later commit supersedes removed symbols; nodes private by default | Integration + manual |
| 9 | Stale contribution (target changed after read) is blocked; idempotent resubmission returns the same receipt | Integration |
| 10 | Anonymous reader (browser and MCP) reads a public project; all writes denied; private project invisible and not enumerable | Integration + MCP |
| 11 | Private-resource isolation across projects; revoked token/grant fails on next request | Integration |
| 12 | `npm run dev` starts the site; Claude Code, Codex CLI, Cursor, VS Code each connect and call one read and one permitted write | Manual evidence |
| 13 | DEFERRED (D-13): Answering assistant run leaves operations, commits, graph, documents and boards unchanged (state diff) | Integration |
| 14 | DEFERRED (D-13): Answer statements labelled graph vs general; citations only to supplied IDs; injected instructions in retrieved text are not followed (stub fixture; real model in the evaluation) | Integration + eval |
| 15 | DEFERRED (D-13): Inference unavailable or misconfigured → typed error in UI; no silent provider or stub substitution | Contract |
| 16 | Layouts usable at phone, tablet and desktop sizes; touch/pen drawing on one real phone and tablet | Playwright + manual |
| 17 | No visitor install or GPU: site works in a stock browser | Manual |
| 18 | DEFERRED (D-13): Model answering/reviewer quality on the 36-case evaluation (`research/models-and-inference.md` section 9) — only if inference is revisited | Eval (optional) |
| 19 | Graph view (D-12, D-15): seeded graph renders; node tap shows provenance; type/layer toggles and legend; shapes differ by type; derivation filters; contradicts edges visible; pinch/pan on tablet/phone; anonymous public read-only | Playwright + manual |

## 4. Local setup (target state after T1; partly verified today)

Verified today: Node 24+, PostgreSQL 17, `npm ci`, `npm run test:isolated` with
`CBOARD_PG_BIN` (see root `README.md`). After T1 the flow becomes:

```sh
cp .env.example .env            # fill CBOARD_PG_* URLs and CBOARD_API_SESSION_SECRET
npm run migrate
npm run dev:seed                # prints dev login links and a PAT for the private project
npm run dev                     # web http://127.0.0.1:5393, API/WS/MCP http://127.0.0.1:5394
```

Services: web (Vite) 5393; API + WebSocket `/ws/boards/:id` + MCP `/mcp` on 5394;
PostgreSQL as configured. No inference service is needed (D-13).

Future local model setup (not part of the milestone): see `research/models-and-inference.md` section 8.

## 5. External-agent connection walkthrough (target state after T11)

Exact syntax must be re-verified against each client's docs at implementation time
(`research/mcp-and-access-control.md` section 9).

- **Claude Code:** `claude mcp add --transport http cboard http://127.0.0.1:5394/mcp --header "Authorization: Bearer $CBOARD_PAT"`
- **Codex CLI:** `~/.codex/config.toml` → `[mcp_servers.cboard]` with `url` and a bearer-token env var.
- **Cursor:** `.cursor/mcp.json` → `{"mcpServers":{"cboard":{"url":"http://127.0.0.1:5394/mcp","headers":{"Authorization":"Bearer ${env:CBOARD_PAT}"}}}}`
- **VS Code:** `.vscode/mcp.json` → `{"servers":{"cboard":{"type":"http","url":"http://127.0.0.1:5394/mcp","headers":{"Authorization":"Bearer ${input:cboard-pat}"}}}}`
- Anonymous public test: same URL without the header; only public-project read tools succeed.

Smoke script for each: `get_project` → `list_boards` → `read_human_board(board_id)` → `create_ai_board`
(optionally with `source_board_ids`) or reuse an AI board → `apply_ai_board_ops` (create one
text element) → `submit_contribution` (one node) → `get_contribution_status`; then attempt
a human-board write by calling `apply_ai_board_ops` with the human board id and confirm refusal.

## 6. Path to hosted (later, nothing provisioned now)

1. Single VM or container host running the Node server + managed PostgreSQL; TLS via
   reverse proxy; same process serves web, API, WS and MCP.
2. Optional read-only GitHub App repository connector (per-repo opt-in) running the same
   `packages/code-context` extractor on demand or on push (D-18 runner 2); repo-derived nodes
   stay private by default.
3. Real login (identity provider [Open]) replacing dev sessions; OAuth 2.1 resource-server
   metadata and an authorization server for MCP; add claude.ai and ChatGPT.
4. Inference: deferred; revisit with strict-open-source models (see
   `research/models-and-inference.md`) if the answering assistant returns.
5. Rate limits, anonymous quotas, audit views, backup/restore.

## 7. Risks

- Excalidraw failed the dense-board save gate in Phase 0; set and measure a new gate in T5.
- MCP 2026-07-28 is new; clients may speak 2025-11-25. Test both in T11.
- Windows long paths block worktrees (see Wave 1 note).
