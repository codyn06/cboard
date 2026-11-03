## Product definition

- Canonical requirements: `docs/product-definition.md`. Read it first.
- Owner decisions: `docs/decisions/product-redefinition-2026-11-02.md`.
- Delivery plan: `docs/plans/local-milestone.md`. Research: `docs/research/`.
- `docs/cboard_prd.md` and `docs/cboard.research.md` are historical where they conflict.
- Superseded work: `docs/archive/README.md`.

## Agent skills

## Graph-first orientation (owner D-23)

- Orient with the local cboard MCP `query_graph` before rereading project docs.
  Use the project ID printed by `npm run dev:seed`; bearer credentials stay in
  environment/private client configuration. `get_project` returns the registry.
- Submit decisions, progress/status and handoff notes through `submit_contribution`
  with provenance. Never write graph tables or local prototype state directly.
  Structural application does not mean factual verification.
- Use `graph_paths`, `graph_changed_since` and `graph_activity` for dependency and
  recency questions. Follow explicit continuation/truncation metadata.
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
