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

## MCP OAuth (optional)

Personal access tokens are the default way an agent signs in to `/mcp`. With `CBOARD_MCP_OAUTH=1`
an MCP client can instead connect with only the `/mcp` URL, through the Supabase OAuth 2.1 server.
It is on for the hosted service; see
[Connecting without a token](docs/guides/using-cboard.md#connecting-without-a-token-oauth).
Off by default; when off nothing changes. Environment (see `.env.example`):

- `CBOARD_MCP_OAUTH`: `1` to enable. Needs `CBOARD_SUPABASE_URL` (the token issuer is
  `<url>/auth/v1`).
- `CBOARD_MCP_RESOURCE`: the MCP URL, default `CBOARD_WEB_ORIGIN` + `/mcp`. Tokens are accepted only
  when their audience is exactly this URL.

Supabase side (owner, once): enable the OAuth server and dynamic client registration, set the
authorization path to `/oauth/consent`. Run
[`packages/postgres/supabase/mcp-oauth-hook.sql`](packages/postgres/supabase/mcp-oauth-hook.sql) in the
Supabase SQL editor with your `/mcp` URL filled in, and register
`public.cboard_oauth_access_token_hook` as the Custom Access Token Hook. Supabase runs hooks only from its
`postgres` database, not from the `cboard` database the migrations write, so this is a separate step.
Then store the same URL in the cboard database with the `INSERT` shown in `.env.example`. The consent page lets the person choose one project and graph scopes; the grant is
stored in cboard, so effective rights are the smaller of the grant and the person's membership.
Connected apps are listed and revoked beside Agent tokens; revoking applies on the next request.

A connection lasts 90 days. After that the app gets 401 from `/mcp`; the person reconnects, which opens
the consent page again. If the OAuth server still remembers the old approval, the page offers
"Remove earlier approval": use it, then start the connection again from the app. If the public URL
changes, update `CBOARD_MCP_RESOURCE` and the `oauth_resource_config` row together; the server logs a
warning at boot when they differ, and until they match every OAuth token is refused.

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
