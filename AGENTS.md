## Product definition

- Canonical requirements: `docs/product-definition.md`. Read it first.
- Owner decisions: `docs/decisions/product-redefinition-2026-11-02.md`.
- Delivery plan: `docs/plans/local-milestone.md`. Research: `docs/research/`.
- `docs/cboard_prd.md` and `docs/cboard.research.md` are historical where they conflict.
- Superseded work: `docs/archive/README.md`.

## Agent skills

## Graph-first orientation (owner D-23)

- Connect to the cboard graph at the start of every session. Which graph and project this
  repository uses is set in `.cboard.json` (server, project ID, token file). Since the #33
  cutover the working graph is the hosted one; the local graph is no longer written. Other
  repositories join the same way (`scripts/cboard-connect.js`, README "Connect another
  repository"). Claude Code connects automatically: `.mcp.json` registers `cboard`
  with a `headersHelper`, and the `.claude/settings.json` SessionStart hook runs
  `scripts/graph-up.js`, which checks the hosted PAT with `list_projects`. The PAT lives in
  the token file named in `.cboard.json` (`.local/cboard-hosted.pat`) or `$CBOARD_PAT`; the owner creates it in the web app with the
  **Agent tokens** button (scopes graph:read, graph:contribute, graph:context, at most 90
  days) and replaces it when it expires or is revoked. The hosted service sleeps when idle, so
  the first call can take up to a minute. Confirm with `list_projects`; if the tools are
  missing or failing, run `npm run graph:status`, then reconnect (`/mcp` in Claude Code).
  Other clients send `Authorization: Bearer <.local/cboard-hosted.pat>` to the same URL.
- Local graph (development and tests only): set `CBOARD_GRAPH_URL=http://127.0.0.1:5394`
  before starting the client. `scripts/graph-up.js` then starts the repo-local PostgreSQL
  and the API if they are down, applies migrations, and issues a new dev PAT
  (`.local/cboard.pat`) if the stored one is rejected. `npm run graph:down` stops that server
  before `npm run dev`, which binds the same port; `npm start` stops it for you. This
  connection is for orientation only. It is not the deferred Claude Code client check.
- Orient with the cboard MCP `query_graph` before rereading project docs. The project ID is the
  `projectId` in `.cboard.json`; bearer credentials stay in
  environment/private client configuration. `get_project` returns the registry.
- Submit decisions, progress/status and handoff notes through `submit_contribution`
  with provenance. Never write graph tables or local prototype state directly.
  Structural application does not mean factual verification.
- Link every new node to an existing node with a specific relation: a decision `answers` the
  issue or question; a task `implements` a requirement or decision; an acceptance criterion
  `tests` a requirement; evidence `supports`/`contradicts`. `mentions` is for loose references
  only. Revise the status node rather than adding a second one. Update a node's status when
  its work merges or its GitHub issue closes. Provenance SHAs come from `git rev-parse`, never
  from memory. Act on the `warnings` that `submit_contribution` returns; `graph_guide` has the
  full rules and status vocabulary, and `graph_health` lists unlinked and stale nodes.
- Use `graph_paths`, `graph_changed_since` and `graph_activity` for dependency and
  recency questions. Follow explicit continuation/truncation metadata.
- A second SessionStart hook (`scripts/graph-brief.js`) puts the status node, recent activity
  and recommended updates in context. Explore, Plan and reviewer briefs start with `query_graph`
  (or the Graphify fallback). Keep the graph current: contribute when a decision is made, a PR
  is opened or merged, a task changes status, and before ending a session. Run the
  `cboard-context sync` the brief recommends when code nodes lag `HEAD`.
- Keep Graphify as fallback while the production endpoint is unavailable. Every
  delegated brief must make `graphify query --graph <absolute graph path>` its
  first call when using that fallback. Do not edit global agent configuration.
- Claude Code/model-service dogfood is deferred by the owner; do not restart it.

### Issue tracker

Issues live in GitHub Issues for codyn06/cboard, via the `gh` CLI. See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one root `GLOSSARY.md` and `docs/adr/`. See `docs/agents/domain.md`.
