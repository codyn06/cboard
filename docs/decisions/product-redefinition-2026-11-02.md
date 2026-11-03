# Product redefinition: owner answers (2026-11-02)

Status: **recorded owner decisions**. The owner supplied a new product definition on
2026-11-02 (human whiteboard, separate AI whiteboard, shared knowledge graph, external
agents through MCP, real-time collaboration, public sharing, a read-only answering
assistant and a separate structural contribution reviewer). It supersedes conflicting
assumptions in the research-job plan and the Q&A-first Phase 2 plan. The canonical
product definition will consolidate these answers; until then this file is the record.

| # | Question | Owner answer | Consequence |
| --- | --- | --- | --- |
| 1 | Canvas foundation (D5 chose custom board B on 2026-10-27) | **Reopen D5, lean Excalidraw.** | Research Excalidraw (+ realtime sync) for both whiteboards; keep ink-core and custom board as preserved, non-active work. Switch is confirmed with the owner after research. |
| 2 | Knowledge graph shape | **General typed graph that keeps the evidence types.** | Typed entities/relationships with provenance in PostgreSQL; sources, excerpts and claims remain specialized node types; reuse revisions, commits and proposals. |
| 3 | Inference budget and operations | **Free open model if possible, otherwise stub.** Follow-up: **stub for the milestone; an optional local OLMo runtime may be documented (not installed) for the owner's own machine.** | No paid inference, no external model calls, no downloads in this stage. Production inference hosting remains an open decision. The local runtime is a development convenience, not the production architecture. |
| 4 | MCP clients to support first | **Claude Code, Claude Desktop / claude.ai, Codex CLI / ChatGPT, Cursor / VS Code.** | Research transport and auth compatibility for all four client families. |
| 5 | Model license strictness | **Strict open source only** (open weights, code and training data under OSI-approved terms). | Primary candidates are fully open models (e.g. Ai2 OLMo). Open-weight models (Gemma, Llama, Qwen, Mistral) are compared only as context, not selected. If strictness materially costs quality on our evaluation, the owner is asked again. |
| 6 | Which external-agent writes pass through contribution review | **Graph changes and document edits.** | AI-whiteboard edits apply directly in real time, attributed to the agent. The human whiteboard is never writable by agents. |
| 7 | Agent edit to an AI-whiteboard element a human changed since the agent read it | **Reject as stale; the agent re-reads.** | Agent writes to the AI whiteboard carry the element version they saw; the server refuses mismatches and returns current state. Human edits are never silently overwritten by agents. |

Second round (after research, 2026-11-02):

| # | Question | Owner answer | Consequence |
| --- | --- | --- | --- |
| 8 | Confirm D5 reversal | **Excalidraw 0.18.1 + custom WebSocket sync** (element `version`/`versionNonce` reconciliation, server-authoritative element store in PostgreSQL). | D5 is now **A (Excalidraw)**. Custom board B, ink-core and `packages/ink` are preserved off the active path. The dense-board target is re-set for the new product and measured, not assumed. Yjs/Hocuspocus is the documented fallback. |
| 9 | Meaning of INV-2 under Excalidraw | **Agents can never modify or delete human-authored elements on either board; humans edit drawings normally.** | Original-point preservation is retired from the active path (the old INV-2 text remains in history). |
| 10 | Automatic-approval criteria | **Accepted as proposed** in `docs/research/graph-and-contributions.md` section 5. | All agent document edits escalate to a human in the milestone. |
| 11 | claude.ai and ChatGPT in the local milestone | **Deferred to the hosted stage** (they need a public HTTPS URL and OAuth). | Milestone MCP clients: Claude Code, Codex CLI, Cursor, VS Code with per-user bearer tokens. |

Third round (after UI review, 2026-11-02):

| # | Decision | Owner answer | Consequence |
| --- | --- | --- | --- |
| 12 | Seeing the graph | **Users must be able to SEE the knowledge graph**, not only list/search it. | Add an interactive node-link graph view (pan, zoom, tap a node for detail, filter by type). |
| 13 | Built-in AI that reads project content | **Removed for now** "until we find a solution". | The answering assistant (Ask) is deferred. With D-14 the reviewer needs no model either, so the milestone has **no inference**. Model research stays as reference for later. |
| 14 | Human approval of graph contributions | **None. Graph contributions are always auto-approved unless there is a merge conflict, which is sent back to the submitting agent.** | Supersedes D-10 for the graph. Conflicts = stale base revision, duplicate entity, invalid relationship or schema. A conflict rejects the whole contribution with structured details; the agent re-reads and resubmits. No human review queue for the graph. Agent document edits still need human approval (D-6, D-10 unchanged for documents). |

Fourth round (graph redefinition, 2026-11-02):

| # | Decision | Owner answer | Consequence |
| --- | --- | --- | --- |
| 15 | Role of the graph | **The graph replaces research, planning (PRD-style) and handoff documents** so agents traverse it instead of rereading documents. Nodes are labelled by type, and humans can toggle types on and off in the view. | Typed knowledge nodes (requirements, decisions, findings, plans, tasks, handoff/status, questions, ideas, sources, ...) become the primary store. |
| 16 | Human-readable documents | **Documents become generated views of the graph.** | No separate Markdown documents to keep in sync. "PRD", "research summary", "plan" and "handoff" pages are read-only renderings of selected node types, with Markdown export. Supersedes the "documents" requirement and the agent document-edit approval rule (D-6/D-10 for documents). |
| 17 | Human editing of graph nodes | **Humans do not edit graph nodes at all; they only view them.** | The graph is written only by external agents (and by the code-context extractor, D-18). The human-node conflict question is moot. Humans steer through whiteboards and their agents. Whether humans may hide or withdraw a bad node is an open question (default: ask an agent to withdraw it). |
| 18 | Project context (Graphify replacement) | **Owner delegated the choice ("whatever works best"); repository crawling is now allowed. cboard must also serve general research that is not tied to a code project.** | Recommendation recorded in `product-definition.md`: one deterministic code-context extractor package, run first as an agent/CLI-side tool against a local checkout (milestone) and later by an optional server-side repository connector (hosted). The code layer is optional per project. |

Fifth round (after trying the prototype, 2026-11-02). These came from the throwaway
prototype on branch `prototype/mvp` (`prototypes/mvp/`); it is not production code.

| # | Decision | Owner answer | Consequence |
| --- | --- | --- | --- |
| 19 | Multiple boards per project | A project has **one or more human boards and zero or more AI boards** (new projects start with one of each). Boards have a name and are archived, not deleted; the last human board cannot be archived. An AI board records the human boards it was built from (`source_board_ids`), shown as its counterpart. Editors, owners and admins create, rename and archive boards of both kinds. Agents may create AI boards only and must name at least one source human board of the same project; they may rename only AI boards they created and never create, rename or archive human boards or archive anything. Humans may create AI boards without sources. (Amended by D-22: sources are optional for agents too.) | Supersedes "exactly one of each per project" in the plan. MCP gains `list_boards` and `create_ai_board`; board read tools take `board_id`. |
| 20 | Agent control of agent-created elements (refines D-7/D-9) | **Agents keep control of elements agents created:** an agent may update or delete an AI-board element any agent created, even after a human edited it. Agents can never modify or delete **human-created** elements. Every agent edit carries `base_version` and is rejected as stale if the element changed since the agent read it, so a human edit made after the agent's read still wins and the agent must re-read. | The prototype's interim stricter rule ("last edited by a human") is dropped. |
| 21 | Sync acknowledgements | The real board sync protocol **acknowledges each ops batch**: per element accepted or rejected, with the server seq. The client keeps unacknowledged elements and resends them after reconnect. | Replaces time-window heuristics (the prototype resent after 10 s). Affects T4. |

Sixth round (2026-11-02).

| # | Decision | Owner answer | Effect |
|---|---|---|---|
| 22 | AI boards without sources (amends D-19) | "The AI does not need to have a source whiteboard from a human; it can make its own whiteboard." Agents may create AI boards with no source human board (their own boards). Sources are optional for everyone; if given they must be existing, non-archived human boards of the same project (an AI board as source is `SCHEMA`; missing or other-project is `NOT_FOUND`). Everything else in D-19/D-20 stands. | `create_ai_board.source_board_ids` is optional (0-10) for agents. |

Seventh round (2026-11-03, after Phase A graph dogfood; owner confirmed in chat):

| # | Decision | Owner answer | Effect |
|---|---|---|---|
| 23 | Graph-first milestone order | Approved: build local startup, graph access, typed graph, deterministic Reviewer, graph MCP, code context and graph/document views before board tasks T2/T4/T5/T7/T8. | Extract project identity/membership into migration 004, agent access into 005 and typed graph into 006. Board tables follow in a later migration. No board service is a prerequisite for graph access. |
| 24 | Final graph vocabulary | Approved the Phase A report: add `acceptance_criterion`, `tests` and scoped `amends`; represent evidence links as provenance-bearing edges, using `contradicts` for challenges. | Keep five layers and remaining node/relation types. Criteria `tests` a task deliverable or requirement; amendments carry scope/rationale. Structural application never means factual verification. |
| 25 | Withdrawal | Approved: agents withdraw with a required reason; records remain stored and hidden by default. | Withdrawal creates a retained revision through contributions; authorized readers may include withdrawn records. Humans request changes through agents and may revoke tokens, preserving D-17. |

Owner deferred the separate Claude Code/model-service dogfood check on 2026-11-03.
Local SDK/MCP evidence is retained; no successful Claude Code client run is claimed.

Owner question answered in conversation (2026-11-02): training a model from scratch is
impractical; browser-side (WebGPU) inference needs a capable visitor GPU and a multi-GB
download, so it may only ever be optional; server-side inference is the plan.

Not yet decided: production inference hosting and budget, automatic-approval criteria,
AI-whiteboard derivation behavior beyond rule 7, public-sharing boundaries for connected
sources, and identity provider for hosted use.
