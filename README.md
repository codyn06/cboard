# cboard

A shared project graph that people and AI agents build together: humans draw and read, agents orient and record.

- **Shared project graph.** Each project has human whiteboards, AI whiteboards and a typed knowledge
  graph with provenance. Public projects are readable by anyone.
- **Agents orient and record.** Claude Code and other MCP clients read the graph before they work and
  write decisions, status and handoffs back, linked and checked by a deterministic Reviewer.
- **Code layer for any language.** `npx @codyn06/cboard sync` adds symbols and imports from your
  repository to the graph.

## Quick start

Requires Node 20 or newer and a Git repository. Run these commands from that repository.

1. Run `npx @codyn06/cboard connect`. Open the printed browser link, sign in and choose or create a project.
2. Run `npx @codyn06/cboard check` to confirm the token and project connection.
3. Run `npx @codyn06/cboard sync` to add the repository's committed code to the graph.
4. Open Claude Code in the repository, approve the `cboard` MCP server and headers helper, then check `/mcp`.

The device login saves a token to the ignored `.cboard/token` file. Reconnect or restart Claude Code
if its server remains pending approval. To renew a token before it expires, see
[Renewing tokens](docs/guides/using-cboard.md#renewing-tokens).

![Example project graph with typed nodes and relationships](docs/images/project-graph.png)

## Start a project

Give the first decisions a goal to answer, for example

```sh
npx @codyn06/cboard connect --goal "Describe the outcome this project should achieve"
```

The agent's session brief explains how to link decisions and create the first status update.
A project can also hold research and planning without code. Code sync is optional for those projects.
See [Research-only project](docs/guides/using-cboard.md#research-only-project-no-repository) and
[Daily use](docs/guides/using-cboard.md#daily-use).

Create a token with **Agent tokens**. Members choose `graph:read`, `graph:contribute` and
`graph:context`. Viewers are read-only and can only create a `graph:read` token.

## Read another project

Use `connect --reference <project-id> --name platform` and a separate token with only `graph:read`.
Claude Code calls that server `cboard-ref-platform`. The repository's writable server is `cboard`.
See the user guide for token setup and Codex configuration.

## Connect without a token

MCP clients that support OAuth can connect with only the hosted `/mcp` URL and sign in through the
browser. See [Connecting without a token](docs/guides/using-cboard.md#connecting-without-a-token-oauth).
For Gemini CLI, Antigravity, Codex, Cursor and VS Code, `connect --client <name>` writes the
project URL (`/mcp/p/<project-id>`) into the agent's config. See
[Connect any agent](docs/guides/using-cboard.md#connect-any-agent).

## Documentation

- [Using cboard](docs/guides/using-cboard.md): connect, sync, check, tokens, other agents, inviting teammates, troubleshooting.
- [Developing cboard](docs/development.md): setup, `npm start`, mobile testing, tests, local graph.
- [Hosting runbook](docs/runbooks/hosting.md): hosted mode, sign-in and invitations, MCP OAuth, deploying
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
