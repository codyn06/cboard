# cboard product definition (canonical)

Status: **canonical, owner-approved requirements as of 2026-11-02, amended 2026-12-26.** This document
supersedes conflicting statements in `cboard_prd.md`, `cboard.research.md`, the
research-job plan and the Q&A-first Phase 2 plan (see `archive/README.md`). Where the PRD
and this document disagree, this document wins. Owner answers: `decisions/product-redefinition-2026-11-02.md`.
Research behind each choice: `research/*.md`. Delivery plan: `plans/local-milestone.md`.

**Owner decisions of 2026-12-24 to 2026-12-26.** Where an older statement or a linked research document disagrees,
these win. They are recorded in the cboard graph.

| Decision | Effect here |
| --- | --- |
| The GPUI desktop app replaces `/next` as the primary client | Section 2 |
| The cutover is complete: the GPUI app is the only client. The React app, `/next` and the Tauri app are removed in 0.4.0 (2026-12-26) | Sections 2, 3.2, 5A and 11 |
| Humans and agents share the scene content. INV-2 does not block agent writes to it | Sections 3, 7 and 8 |
| Hosted mode (Node, PostgreSQL, Supabase) is retired. Devices sync through a relay | Sections 2, 7, 8, 9 and 11 |

Architecture: a Rust workspace (`crates/`) with SQLite storage. Scene design:
[ADR 0004](adr/0004-unified-scene-graph.md).

Each statement is tagged: **[Req]** approved requirement, **[Impl]** implemented today,
**[Choice]** proposed implementation choice (owner-confirmed where noted), **[Deferred]**,
**[Open]** unresolved decision.

## 1. Product

A local-first, human–AI collaborative workspace that runs on the user's own computer. Each
**project** contains:

1. one **scene** that people and agents edit together: notebooks, canvases, documents, PDF
   annotations and design frames,
2. the older **human and AI whiteboards**, which agents reach through MCP and no client shows,
3. a shared **knowledge graph** that replaces research, planning and handoff documents
   (owner D-15) and is written only by agents (D-17),
4. **documents**: agent-written, cited pages organised for people to read (#148, supersedes D-16),

with real-time collaboration through a relay and external agents through **MCP**. [Req]

One built-in role exists in the milestone: a deterministic, non-model **contribution
reviewer** (applier). The read-only **answering assistant** is deferred (owner D-13). [Req]

## 2. Clients, hosting and inference boundaries [Req]

| Concern | Requirement |
| --- | --- |
| Client | The GPUI desktop app (`crates/cboard-desktop-gpui`) is the only client. [Impl] The React app, `/next` and the Tauri app are removed, with the HTTP and WebSocket routes only they used. |
| Background running | Closing the window keeps the app, its server and the MCP endpoint running in the system tray, where the user can open the window again, copy the MCP URL or quit. A setting turns this off, and then closing quits. Where the desktop has no tray, closing quits. Starting cboard again shows the running window. (owner, 2026-12-26) [Impl] |
| Unsaved edits | Closing, quitting, or leaving a read-only project or page never drops unsaved edits without asking. [Req] [Impl] |
| Released app | `.github/workflows/release.yml` builds it since v0.4.0-rc.1. It takes over the Tauri app's identity: the MSI UpgradeCode, the bundle ID `com.codyn06.cboard` and the download names. Tauri installs (v0.3.0 and older) are not offered it as an update until the GPUI app can update itself (owner, 2026-12-25). |
| Application hosting | The app, API and MCP endpoint run on the user's computer, bound to loopback, with one SQLite database. There is no account or login. |
| Other devices | Local-first sync through a relay (`cboard-sync`, `cboard-relay`), which anyone can host. |
| Known gaps from v0.3.0 | PDF import and viewing: the server code stays, behind the `pdf` feature that no release turns on. The app has no screen for marking a graph node public. The app does not update itself. |
| Hosted mode | Retired. No new work targets the Node, PostgreSQL and Supabase service. |
| Inference | None (owner D-13, D-14). If it is revisited, credentials never reach a client, and where it runs is **[Open]**. |

## 3. Scene and whiteboards

### 3.1 Scene (current)

- **One scene per project.** Notebooks, canvases, documents, PDF annotations and design frames are
  nodes of one Loro document. SQLite keeps its snapshot, an update log and searchable projections.
  See [ADR 0004](adr/0004-unified-scene-graph.md). [Req, owner 2026-12-08] [Impl]
- **Shared content.** The scene has no human-only or agent-only parts. People and agents edit the
  same nodes, and an agent may change or delete a node a person made. INV-2 does not apply to the
  scene. [Req, owner 2026-12-24] [Impl]
- **Agent access.** Agents read and write the scene through MCP (`query_scene`, `read_scene_node`,
  `write_scene_ops`). A write needs the `board:write` scope and the editor role. It is labelled as an
  agent write, and applies completely or not at all. [Impl]
- **Separate from the graph.** Scene writes never change the knowledge graph, and people still never
  write graph nodes (D-17). [Req]

### 3.2 Older whiteboards

These rules cover only the Excalidraw boards in the `whiteboards` tables. They do not apply to the
scene. Existing boards are also imported into the scene, where section 3.1 applies to the copy.

Since 0.4.0 no client shows these boards, and their HTTP and WebSocket routes are gone (owner,
2026-12-26). The data stays, and agents still use the board tools over MCP. What people can do with a
board below therefore describes v0.3.0 and older; the limits on agents still apply.

- **Human whiteboard.** Excalidraw-like canvas (shapes, arrows, text, images, freehand).
  Editable by authorized humans. External agents can **read only**: scene JSON, a derived
  digest, and rendered PNG/SVG snapshots. [Req] Enforced in the server and tools, never by
  prompts (section 8). [Req]
- **Multiple boards (owner D-19).** A project has one or more named human boards and zero
  or more named AI boards; new projects start with one of each. Boards are archived, never
  deleted; the last human board cannot be archived. Editors, owners and admins create,
  rename and archive boards of both kinds. Agents may create AI boards only (sources optional, D-22: an
  agent may start its own AI board), may rename only AI boards they created, and
  never create, rename or archive human boards or archive anything. Anyone may create AI
  boards without sources. [Req, owner D-19, D-22]
- **AI whiteboard.** Separate canvas that external agents build using one or more human
  boards as input; also editable by authorized humans. Agent edits never touch the human
  whiteboard. No continuous automatic synchronization between boards. [Req]
- **Agent edits to the AI whiteboard** apply directly in real time, attributed to the
  agent. Each agent element edit carries the element version it read; if the element
  changed since, the server rejects that edit and returns the current element; the agent
  re-reads. On an exact-version tie a human edit wins. [Req, owner D-7]
- **Agents can never modify or delete human-created elements on either board**; humans
  edit drawings normally. This is the current meaning of INV-2, and it covers these boards only.
  [Req, owner D-9, 2026-12-24]
- **Agents keep control of agent-created elements:** an agent may update or delete an
  AI-board element any agent created, even after a human edited it, but only with the
  version it just read; a human edit after that read makes the agent edit stale and the
  agent must re-read. [Req, owner D-20]
- **Relationship between boards:** an AI board may record the human boards it was built from
  (optional `source_board_ids`, board level, human boards of the same project), shown as its
  counterpart; an agent's own AI board has none. [Req, owner D-19, D-22] Each
  AI-board element an agent creates may record the
  human-board element IDs and versions it was derived from (provenance, shown on hover).
  (`derived_from`, element level). [Choice] How agents decide *what* to rebuild is up to the agent; the product does not
  auto-regenerate. [Req]
- **Collaboration** is real-time with presence, Google-Docs-like; no pull-request workflow;
  no user-facing version history (internal revisions allowed). Reconnect and resync on
  unreliable connections; full offline editing not required. [Req]
- **Implementation:** server-authoritative element rows in SQLite. Up to v0.3.0, Excalidraw 0.18.1
  with custom WebSocket sync. New work uses the scene instead (section 3.1). [Choice, owner D-8, 2026-12-08]
  Each ops batch is acknowledged per element (accepted or rejected, with the server seq). [Req, owner
  D-21] [Impl]

## 4. Knowledge graph (owner D-15..D-18)

**Purpose.** The graph **replaces** research notes, planning (PRD-style) and handoff
documents. Agents traverse the graph (bounded queries) instead of rereading documents;
humans see it as a typed graph view and as generated document views (section 5). [Req, D-15]

**Writers.** Humans do **not** edit graph nodes at all; they only view them. The graph is
written only by (a) external agents through contributions and (b) the code-context
extractor (below), which submits through the same contribution path under the identity of
the agent that runs it. Humans steer through
the whiteboards and their own agents. [Req, D-17]

**Node types, grouped into layers** (owner-confirmed 2026-11-03, D-24).
Every node has: type, title, body (Markdown, size-capped), status
where relevant, provenance, creating agent, revision. [Choice]

| Layer | Node types |
| --- | --- |
| Research | Question, Source, Excerpt, Claim/Finding, Hypothesis, Idea |
| Planning | Requirement, Acceptance criterion, Decision (options, rationale), Plan, Milestone, Task (status, `depends_on`), Risk, Open issue |
| Handoff/status | Status update, Handoff note (what changed, what is next, blockers); time-stamped and superseding |
| Whiteboard | Board interpretation (linked to human/AI board elements at versions) |
| Project context (optional) | Repository, Module, File, Symbol, Dependency, Config |

Relation registry (examples): `supports`, `contradicts`, `qualifies`, `derived_from`,
`answers`, `implements`, `depends_on`, `blocks`, `supersedes`, `part_of`, `mentions`,
`contains`, `imports`, `calls`, `references`, `tests`, `amends`. Evidence links are
provenance-bearing edges (`supports`, `contradicts`, `qualifies`), not separate nodes.
An acceptance criterion `tests` a task deliverable or requirement. `amends` points
from newer to older decision with required scope and rationale; `supersedes` is
reserved for complete replacement. Types and relations live in a registry the
Reviewer validates against. [Req, D-24]

Lifecycle (`active`, `superseded`, `merged_into`, `withdrawn`) is separate from
type-specific progress status. Each knowledge node type has a fixed status vocabulary
(for example task: todo, doing, done, planned, deferred, dropped); `graph_guide` lists
it. A status outside the vocabulary is applied with a `STATUS_UNKNOWN` warning, never
rejected. [Req, #96, 2026-11-23] Agents may withdraw with a required reason through
contributions. Withdrawn revisions remain stored and are hidden by default;
authorized readers may explicitly include them. Humans never write graph records.
[Req, D-25] Owner-approved exception (2026-11-14),
[ADR 0003](adr/0003-compact-imported-code-history-on-free-plan.md), permits compaction of
historical importer-owned project-context revisions while preserving every logical head and
its selected revision, all knowledge history, and explicit recovery for historical-read gaps.
The maintenance implementation remains pending.

**Delivery order (D-23):** startup, graph access, typed graph, Reviewer, graph MCP,
code context, graph/document views, then board work. All of these are built.

- **Changes only through explicit submissions.** The graph is never rebuilt automatically
  when a whiteboard changes; it may stay unchanged until an agent updates it. [Req]
- **Provenance** links every node/edge revision to its sources (excerpt, repository
  location at a commit, whiteboard element at a version, contribution, URL). [Req]
- **Contributions auto-apply unless they conflict (owner D-14).** No human approval queue.
  A conflict rejects the whole contribution (nothing applied) and returns structured,
  machine-readable conflict details to the submitting agent, which re-reads and resubmits.
  Conflicts are: stale base/expected revision; duplicate entity (exact normalized
  label/alias/`client_key` match of the same type, or trigram similarity above a "probable
  duplicate" threshold); invalid relationship or schema/registry violation; size limit
  exceeded. [Req]
- **Structural application is not factual verification.** UI says "structurally checked/applied",
  never "verified"; views and nodes never present structural checks as verification
  (INV-9, INV-18, INV-30). [Req]
- **Disagreement is preserved:** contradictory claims stay as separate nodes linked by a
  `contradicts` relation. [Req]
- **Graph view (D-12, extended by D-15).** Humans see the graph as an interactive
  node-link view: pan, zoom, tap/click a node for detail with provenance, **toggle node
  types and whole layers on/off**, with a legend; types differ by colour **and** shape/icon
  (never colour alone); filter by derivation (extracted/inferred/ambiguous); highlight
  `contradicts` edges. Rendering is bounded to the visible query or neighbourhood.
  Read-only for everyone; works with mouse, touch and pen. [Req]
- **Project context (D-18), optional per project.** cboard also serves general research
  with no code, so the Project context layer exists only if a project uses it. A single
  deterministic extractor (`crates/cboard-context`) parses a repository checkout
  with tree-sitter into code nodes (repository,
  directory/module, file, symbol: function/class/type, config/dependency) and edges
  (`contains`, `imports`, `calls`, `references`, `implements`, `depends_on`). Each carries
  provenance {repo, commit, path, line range} and a derivation: `extracted` (read from the
  AST) or `inferred` (name-resolution heuristics). It uses the idempotent `client_key`
  scheme (`research/graph-and-contributions.md` section 4). Each sync is a **snapshot per
  commit**: nodes from older commits that are no longer present are marked superseded, not
  deleted. This replaces Graphify as the code-knowledge source. [Req, D-18] Historical imported
  code revisions may be compacted under the owner-approved retention exception in
  [ADR 0003](adr/0003-compact-imported-code-history-on-free-plan.md). Every current logical head,
  including inactive heads, remains retained.
  - **Runner:** `cboard sync`, run by a human, an agent or a Git hook on a local checkout. It
    submits batches through `submit_contribution`, the same Reviewer path agents use, and needs no
    token on a local server. There is no `sync_code_context` MCP tool. [Choice] [Impl]
  - The server-side repository connector planned for hosted mode is dropped with it.
  - cboard produces **no semantic/LLM summaries** of code (no inference, D-13). Agents may
    submit interpretive nodes linked to code nodes.
  - Repository-derived nodes are **private by default**, even in public projects (section 9).
- **Implementation:** general revisioned typed graph in SQLite (`crates/cboard-storage`), with
  full-text and trigram search and bounded recursive traversal. [Choice, owner D-2] [Impl]

## 5. Documents (agent-written pages for people; owner #148, supersedes D-16)

- A **document** is a named, ordered set of **document pages** written for people to read. Pages
  are `document_page` graph nodes in a separate `documents` layer, written by agents through
  `submit_contribution` with provenance. Humans read documents; they never write them (D-17). The
  server runs no inference (D-13 kept). ADR: `docs/adr/0002-documents-are-agent-written-graph-pages.md`. [Req]
- Core documents: **PRD**, **Research**, **Plan**, **Handoff**. Agents may add pages and further
  documents. Each document opens with an **Overview** page (summary and table of contents); pages
  nest at most one level (`part_of`) and are ordered by an `order` property. [Req]
- Page prose cites knowledge nodes inline (`[[cite:<node-id>]]`). The Reviewer rejects a page that
  cites a missing node, a node the page may not show, or another page, and warns on uncited factual
  paragraphs. Nothing cites a page, and pages are left out of default graph queries, context and
  briefs. [Req]
- A page whose cited nodes changed after it was written is shown as **stale** on read, with the
  changed nodes listed; `graph_health` lists stale pages so agents can refresh them. [Req]
- The writing rules agents follow are the document convention, served by `graph_guide` and
  mirrored in `docs/agents/document-convention.md`. [Req]
- Documents are readable by everyone who can read the project and respect section 9: a page is
  shown to anonymous readers only when every node it cites is publishable. They carry the
  "structurally checked, not verified" wording. [Req]
- Each document exports as Markdown (citations as footnotes) and prints to PDF. MCP
  `render_view(project_id, view)` returns a document's pages as Markdown. The older generated node
  listing stays available as a "raw graph listing". [Choice]

## 5A. Journal (owner 2026-11-22, retired 2026-12-12)

The owner retired both journals on 2026-12-12. Since 0.4.0 the app has no Journal view and its routes
are gone. The entries stay in the database, and the MCP journal tools keep working until they are
retired separately (owner, 2026-12-26). The rules below still bind those tools.

- Each project has two journals, the **human journal** and the **AI journal**: dated research-log
  entries in which people and agents note what they did and what they plan to do. Journals have
  their own store, outside the graph; humans still never write graph nodes (D-17). Decision:
  `docs/decisions/journal-and-public-agent-reads-2026-11-22.md`. [Req]
- An entry has a title (1-200 characters), a Markdown body (at most 20,000 characters), a kind
  (`did`, `plan`, `idea` or `note`), up to 10 tags, its author and timestamps. A `plan` entry can be
  marked done. [Req]
- People (editor or above) wrote the human journal, up to v0.3.0. Agents write
  only the AI journal, through MCP `add_journal_entry` and `update_journal_entry`; they read both
  journals with `list_journal_entries`. Only an entry's author edits, ticks done or removes it.
  Removing archives the entry; it is never shown again. [Req]
- Journals are readable only by project members and their agents. They stay hidden on public
  projects, from anonymous readers and from agents without membership. An archived project's
  journals are read-only. [Req]

## 6. Built-in AI roles

### 6.1 Answering assistant [Deferred]
Removed from the active path "until we find a solution" (owner D-13); the milestone has no
inference at all. Intended design, kept for later: read-only, answers from supplied graph and
whiteboard information, labels graph-supported vs general statements, treats retrieved
content as untrusted, enforced read-only by capability (INV-29 audit logs allowed).
Reference: `research/models-and-inference.md`.

### 6.2 Contribution reviewer [Req]
- Separate internal principal (`Reviewer`), distinct from agents, humans and any future
  assistant. It is a **deterministic, non-model** checker and applier.
- Validates a contribution (schema, registry types, relationships, size, provenance, base
  revisions), detects conflicts and, when there are none, applies it in one transaction.
  Never invents research, ideas or factual material; never alters supplied content; never
  erases legitimate factual disagreement (disagreement stays as `contradicts` edges).
- **Auto-apply rules (owner D-14, supersedes D-10 for the graph):** every graph contribution
  is applied unless it conflicts (section 4). A conflict rejects the whole contribution and
  returns structured details to the agent. A validation or policy-evaluation error never
  applies a contribution; it rejects it back to the agent. Humans do not
  write graph nodes (D-17) and document pages are contributions like any other (section 5). Approval wording is "structurally
  checked/applied", never "verified". Details: `research/graph-and-contributions.md` section 5
  (historical where it conflicts).
- **Model:** none in the milestone. Model-assisted near-duplicate judgment is deferred.
  Research is retained (`research/models-and-inference.md`); strict open source (owner D-5)
  remains binding when inference is revisited. [Deferred]

## 7. MCP

- Part of the near-term product. [Req]
- Authorized external agents can: read and write the scene; read/query the graph; submit graph
  contributions; render document views; read both older whiteboards and write the AI one. They
  never write the older human whiteboard. [Req]
- Transport: Streamable HTTP, stateless, single `/mcp` endpoint, MCP revision 2026-07-28,
  tested against 2025-era clients. [Choice]
- Auth: the local server needs no token. It accepts loopback connections only, checks `Host` and
  `Origin`, and treats the caller as the local user's agent. A call is bound to one project by its
  URL, by a header, or else by the project open in the app. [Choice] [Impl] Personal access tokens
  and OAuth belonged to hosted mode: this server issues no tokens.
- Clients: Claude Code, Codex, Antigravity, Cursor, VS Code and other local MCP clients. claude.ai and
  ChatGPT need a public server, so they are not supported. [Req, owner D-4]
- A successful connection never implies authorization; each request is checked for that
  project and action. [Req]
- The tools are defined in `crates/cboard-server/src/mcp/tools.json`: graph, scene, whiteboard and
  journal tools. There is no `list_projects`, because each call is bound to one project.
  Board read/write tools take `board_id`; `create_ai_board` takes optional
  source human boards (D-19, D-22). [Choice] [Impl]

## 8. Permission matrix [Req]

R read, W direct write, C contribute (auto-applied by the Reviewer unless conflicting), `-` none.
"Human board" and "AI board" are the older whiteboards (section 3.2).

On a local server the person using the app is the owner, and an agent connected over MCP acts for
them. The anonymous, viewer and editor rows come from hosted mode. The server still enforces them,
but only a project imported from the hosted service can have such members.

| Principal | Scene | Human board | AI board | Graph | Views | Sharing settings |
| --- | --- | --- | --- | --- | --- | --- |
| Anonymous reader or non-member agent of a public project (owner #193) | People: -. Agents: R | R | R | R (public content only) | R | - |
| Viewer | R | R | R | R | R | - |
| Editor | R/W | R/W | R/W | R | R | - |
| Owner / admin | R/W | R/W | R/W | R | R | R/W |
| External agent, authorized for a user | R/W, including nodes people made | R | R/W (version-checked; never alters human-created elements; may create AI boards, with or without sources, D-19/D-22) | R, C | R | - |
| Code-context extractor (runs as the agent) | - | - | - | C (Project context layer only) | - | - |
| Answering assistant (deferred) | R (as the asking user) | R (as the asking user) | R (as the asking user) | R (as the asking user) | - | - |
| Contribution reviewer (deterministic) | - | - | - | R, applies contributions automatically unless conflicting | R | - |

Rules:
0. Board management (owner D-19): editors, owners and admins create, rename and archive boards of both kinds; agents create AI boards only (sources optional, D-22; if given, human boards of the project) and rename only AI boards they created; nobody archives the last human board; agents never archive anything.
1. Agents cannot write the older human whiteboards at any layer: there is no tool for it, the access
   policy refuses it, and a database trigger blocks it. The scene has no such rule (section 3.1).
2. An agent's effective rights = min(grant scopes, delegating user's rights, visibility).
3. No principal approves its own contribution; reviewer application is never human review.
   Contributions need no human approval (D-14).
4. Humans never write graph nodes (D-17); the graph's writers are agents and the code-context
   extractor. Withdrawal is agent-only with a retained reasoned revision (D-25).
5. Revocation and permission changes take effect on the next request or sync message.
   Revoking an agent's token is the owner's tool against a misbehaving writer.
6. Project lifecycle (owner, #92; ADR `docs/adr/0001-archive-is-the-undo-window-for-project-deletion.md`):
   only the project owner archives, restores or deletes a project, through the desktop app; agents
   never do. An archived project is read-only for every principal (agent tokens keep read access;
   contributions and board writes are refused) and hidden from the main project list and from
   anonymous readers; restoring brings back its previous visibility. Only an archived project can be
   deleted; deletion is immediate and permanent and removes all of the project's data, including
   its tokens and invitations. A minimal lifecycle record (project, actor, time) is kept.
   `list_projects` marks archived projects; deleted projects disappear.
7. Journals (section 5A): members read both journals; viewers only read. Editors, admins and
   the owner write the human journal; agents write only the AI journal, with editor membership
   and `graph:contribute`. Only the author changes an entry. Non-members, including anonymous
   readers of public projects, never see journals.
8. Public reads by non-member agents (owner #193). This applied to hosted mode, and nothing serves it
   today: an agent without a token, or with a token for another project, may read a public project
   with exactly the anonymous reader's rights. It never writes and never sees journals. Tokenless
   MCP reads were limited to 60 requests per minute per IP, and tokenless `GET /v1/graph/*` reads to
   120.
9. Public nodes (owner 2026-11-22, #192): on a public project, a hand-written graph node is shown
   to anonymous readers and non-member agents only when it is marked public. Editors, admins and
   the owner mark or unmark nodes (the desktop app has no screen for it yet); an agent may ask for a node to be public in
   `submit_contribution`, which is honored when the token's user is an editor or above. Marking a
   node public is not a graph write (D-17 holds). Repository-derived and Project context nodes can
   never be marked public. Members always see every node.
10. Settings (owner 2026-11-22): the owner and admins rename a project (1 to 200 characters,
   names need not be unique); only the owner switches a project between public and private, and
   making it public is confirmed first. Neither works on an archived project. Each rename and
   visibility change is added to the lifecycle record with the old and new value. Each signed-in
   person changes their own display name. Agents do none of these. The colour theme (light, dark
   or match the system) is a per-device preference stored by the app, not on the server.

## 9. Sharing [Req]

**Today a project is shared through a relay.** The owner creates a `cboard://join` invite link, and
everyone with the link can read and edit the project. The relay stores project content
unencrypted, so the owner chooses a relay they trust. [Impl]

The rules below were written for hosted mode. No server publishes projects now that it is retired.
They stay binding for any future public surface.

- Public projects are readable without login, including by MCP agents. Public never grants
  editing. Editing requires invitation by the owner or admins. Private content stays
  access-controlled.
- Making a project public publishes its boards, document views and graph content marked as
  publishable; it never publishes connected private repositories, credentials, other
  projects, or repository-derived graph content unless the owner explicitly marks it
  public. **Repo-derived (Project context) nodes are private by default even in public
  projects**, and views omit them accordingly. [Choice: allow-list publication,
  repository-derived content excluded by default]
- **Hand-written nodes are members-only by default** and are published one by one by marking them
  public (section 8 rule 9; owner 2026-11-22, #192). Nodes that existed on a project that was
  already public on 2026-11-22 were marked public when the rule shipped, so those projects did
  not change. Code sync keeps its bounded source excerpts in symbol bodies; they are
  repository-derived and members-only. Decision: `docs/decisions/publish-gate-2026-11-22.md`.
- Forks, stars and comments: desired, scheduled after the milestone. [Deferred]
- User-facing version history and pull requests: out of scope. [Deferred]

## 10. Out of the active path

The answering assistant, inference hosting, Research jobs, Auto/Manual job modes, job cards, stopping rules, analysis notebook,
export packages, the 12-step research journey, an elaborate Q&A system, social features,
autonomous research orchestration and a generalized grants framework are **not**
prerequisites for the milestone. Their requirements remain in the PRD as history or
later roadmap; none blocks the whiteboard/MCP vertical slice. [Deferred]

## 11. Open decisions

1. [Open later] Answering assistant and inference (deferred, D-13): hosting, budget and data
   boundary; Olmo licence questions; whether Dolma 3 / Dolci data satisfy strict open source.
2. [Closed, owner 2026-12-24] Identity provider and login for hosted use: hosted mode is retired.
3. [Closed, owner 2026-12-24] Grant granularity and graph sub-scopes: this server issues no tokens.
4. [Resolved, owner 2026-11-22] Anonymous MCP rate limits: tokenless reads of public projects
   are limited to 60 requests per minute per IP (#193).
5. [Resolved, owner 2026-11-03] Dense-board performance target and accessibility bar:
   tiered canvas gate in `plans/local-milestone.md` T5 (500 in view gated; 2,000 dense
   recorded only; axe-core no serious/critical on non-canvas UI).
6. [Resolved, owner 2026-11-03] Image uploads are in the milestone: sha256-keyed,
   png/jpeg/webp/gif only, at most 5 MB per file and 50 MB per project.
7. [Resolved, D-25] Agents withdraw with a reason; records are retained and hidden
   by default. Owners ask agents and can revoke tokens.
8. [Closed, owner 2026-12-24] Server-side GitHub connector: dropped with hosted mode.
9. [Resolved, D-24] Node vocabulary and layers confirmed; see section 4.
10. [Resolved, owner 2026-12-26] The cutover to GPUI is complete: the other clients are removed in 0.4.0.
    Still open: when PDF support returns, and when the board and journal MCP tools are retired.
11. [Open] When to shut down any hosted service that still runs, and what happens to its data and
    backups.
