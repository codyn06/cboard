# cboard

A shared project graph that people and AI agents build together: humans draw and read, agents orient and record.

- **Shared project graph.** Each project has human whiteboards, AI whiteboards and a typed knowledge
  graph with provenance. Public projects are readable by anyone.
- **Agents orient and record.** Claude Code and other MCP clients read the graph before they work and
  write decisions, status and handoffs back, linked and checked by a deterministic Reviewer.
- **Code layer for any language.** `npx @codyn06/cboard sync` adds symbols and imports from your
  repository to the graph.

## Quick start

1. In the cboard web app, create a project and a token (**Agent tokens** in the project header).
2. In your repository, run `npx @codyn06/cboard connect --project <id> --no-login` to write the configuration only.
3. Save the token to `.cboard/token`.
4. Run `npx @codyn06/cboard sync`, then open Claude Code in the repository.

Claude Code asks once to approve the `cboard` MCP server; restart it and check with `/mcp`.

## Documentation

- [Using cboard](docs/guides/using-cboard.md): connect, sync, check, tokens, Codex, inviting teammates, troubleshooting.
- [Developing cboard](docs/development.md): setup, `npm start`, mobile testing, tests, local graph.
- [Hosting runbook](docs/runbooks/hosting.md): hosted mode, sign-in and invitations, deploying
  ([release](docs/runbooks/release.md), [backup](docs/runbooks/backup.md)).
- [`@codyn06/cboard` package](packages/code-context/README.md): commands, flags, languages, adding a language.
- Requirements: [product definition](docs/product-definition.md), [plan](docs/plans/local-milestone.md),
  [owner decisions](docs/decisions/product-redefinition-2026-11-02.md); conventions in [AGENTS.md](AGENTS.md).

## Status

Pre-release. The hosted service is invite-only; the command-line package `@codyn06/cboard` is on npm.
Many requirements in the product definition are not built yet.

## Contributing and licence

Contributors start with [docs/development.md](docs/development.md) and [AGENTS.md](AGENTS.md).
The repository is private and has no top-level licence; the published `@codyn06/cboard` package is
[MIT](packages/code-context/LICENSE).
