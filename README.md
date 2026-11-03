# cboard

cboard is a browser-based workspace where people and external AI agents collaborate. Each project has one or more human whiteboards, AI whiteboards that agents build from them, and a typed knowledge graph written only by agents (humans view it and read generated document views: PRD, research summary, plan, handoff). External agents connect over MCP; public projects are readable by anyone. These are requirements; most are not built yet (Phase 0 and 1 delivered the operation service, revisions, Cedar authorization and an evidence loop).

See `docs/product-definition.md` for requirements, `docs/decisions/product-redefinition-2026-11-02.md` for owner decisions (D-1..D-21), `docs/plans/local-milestone.md` for the plan, and `AGENTS.md` for conventions.

## Try the prototype

`prototypes/mvp/` is a throwaway, end-to-end prototype of the product (Excalidraw boards with live sync, multiple human/AI boards, graph view, document views, contributions and an MCP endpoint), built to check the flows before the real milestone build. It needs no PostgreSQL:

```sh
npm install
npm run dev -w @cboard/proto-mvp   # http://127.0.0.1:5400 (web, REST, WebSocket and /mcp)
```

Seeded users, tokens, the Claude Code connection command and a 10-minute demo script are in `prototypes/mvp/README.md`. It is not production code; the plan rebuilds each part properly.

## Setup

Requires Node.js 24+ and a local PostgreSQL (17 used for Phase 0).

```sh
npm install
export CBOARD_PG_ADMIN_URL=postgres://postgres@localhost:5432/postgres
export CBOARD_PG_OWNER_URL=postgres://cboard_migrator@localhost:5432/postgres
export CBOARD_PG_RUNTIME_URL=postgres://cboard_runtime@localhost:5432/postgres
npm run format:check && npm run lint && npm test   # test runs tsc -b first
```

Keep the superuser password out of the repo and the URL: use a PostgreSQL pgpass file
or `PGPASSWORD` in your environment.

Normal `npm test` requires pre-provisioned direct login URLs in
`CBOARD_PG_OWNER_URL` (cboard_migrator) and `CBOARD_PG_RUNTIME_URL` (cboard_runtime),
as well as `CBOARD_PG_ADMIN_URL`, all on the same server. The roles must have LOGIN,
no superuser/CREATEDB/CREATEROLE/REPLICATION/BYPASSRLS privileges and no parent-role
memberships; runtime also requires NOINHERIT. Setup validates these attributes and
direct login identity without creating, altering, or dropping roles. It creates a
uniquely named throwaway database owned by the migrator, applies migrations, runs
the suite as runtime (no DELETE/TRUNCATE), and drops only that database on teardown.
These URLs are never read by product code. Keep passwords out of command history.

To run without touching roles on a shared PostgreSQL instance, set `CBOARD_PG_BIN`
to an installed PostgreSQL bin directory and run `npm run test:isolated`. For example,
in PowerShell:

```powershell
$env:CBOARD_PG_BIN = 'C:/Program Files/PostgreSQL/17/bin'
npm run test:isolated
```

Browser suites that need the database use the same disposable runner:
`npm run test:browser -- [playwright args]` (needs `CBOARD_PG_BIN`; it fails clearly
without it). `npm run test:browser:external` instead uses an externally provisioned
instance and requires `CBOARD_PG_ADMIN_URL`, `CBOARD_PG_OWNER_URL` and
`CBOARD_PG_RUNTIME_URL`; it fails when any is missing and never skips.

The PostgreSQL runner initializes a fresh temporary cluster, binds it to a free loopback
port, checks its data-directory identity before provisioning test roles, runs the
normal suite with explicit isolated URLs, then stops and removes that instance.
It uses trust authentication only for the disposable local instance; do not expose
it to an untrusted local environment. Any future tests that mutate role attributes
must use an isolated cluster, not merely a throwaway database on a shared server.

Playwright-managed Vite servers disable filesystem watching and HMR to avoid reloads
during measurements. Normal development commands retain both. Keep source edits and
builds separate from measured runs. On Windows, the test process needs permission to
terminate its own server process tree; a restricted sandbox can leave teardown waiting.

## Packages

| Package                      | Purpose                                                          |
| ---------------------------- | ---------------------------------------------------------------- |
| `packages/contracts`         | Records, envelope, receipts, reason codes, validator/evaluator seams |
| `packages/authorization`     | Cedar policy set and evaluator (cedar-wasm) behind an interface   |
| `packages/postgres`          | Migrations, append-only store, transaction adapter (private)      |
| `packages/operation-service` | The only semantic writer: the 15 named operations                 |
| `prototypes/mvp`             | Throwaway MVP prototype (not production; see its README)          |
