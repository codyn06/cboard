## Product definition

- Canonical requirements: `docs/product-definition.md`. Read it first.
- Owner decisions: `docs/decisions/product-redefinition-2026-11-02.md`.
- Delivery plan: `docs/plans/local-milestone.md`. Research: `docs/research/`.
- `docs/cboard_prd.md` and `docs/cboard.research.md` are historical where they conflict.
- Superseded work: `docs/archive/README.md`.

## Agent skills

## Graph-first orientation (owner D-23)

- Connect to the cboard graph at the start of every session. Claude Code does it
  automatically: `.mcp.json` registers `cboard` (`http://127.0.0.1:5394/mcp`) with a
  `headersHelper`, and the `.claude/settings.json` SessionStart hook runs
  `scripts/graph-up.js`. That script starts the repo-local PostgreSQL and the API
  if they are down, applies migrations, checks the PAT with `list_projects`, and
  issues a new dev PAT if the stored one is rejected. Confirm with
  `list_projects`. If the tools are missing or failing, run `npm run graph:up`, then
  reconnect (`/mcp` in Claude Code). Other clients: run `npm run graph:up` first and
  send `Authorization: Bearer <.local/cboard.pat or $CBOARD_PAT>`. Run
  `npm run graph:status` to check and `npm run graph:down` to stop the server before
  `npm run dev`, which binds the same port. `npm start` (and `npm run start:mobile`) stops it
  for you and serves the same `/mcp`, so the connection keeps working. Restart it after switching branches, so
  the server runs current code. This connection is for orientation only. It is not
  the deferred Claude Code client check.
- Orient with the local cboard MCP `query_graph` before rereading project docs.
  Use the project ID printed by `npm run dev:seed`; bearer credentials stay in
  environment/private client configuration. `get_project` returns the registry.
- Submit decisions, progress/status and handoff notes through `submit_contribution`
  with provenance. Never write graph tables or local prototype state directly.
  Structural application does not mean factual verification.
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
