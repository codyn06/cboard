# Developing cboard

For contributors working in this repository. To use cboard from another repository, see
[the user guide](guides/using-cboard.md); to run the hosted service, see
[the hosting runbook](runbooks/hosting.md).

See `product-definition.md` for requirements, `decisions/product-redefinition-2026-11-02.md` for
owner decisions (D-1..D-21), `plans/local-milestone.md` for the plan, and `../AGENTS.md` for conventions.

## Quick start

Needs Node.js 24+ and PostgreSQL 17 installed. You do not need a running server or any
configuration first.

```sh
npm start              # this computer: http://127.0.0.1:5393
npm run start:mobile   # tablet or phone on the same Wi-Fi, over HTTPS
```

Both commands work on a fresh clone and every day after. Each run:

1. Runs `npm install` when `node_modules` is missing.
2. On the first run (no `.env`), creates a private PostgreSQL cluster in `.local/postgres` with the
   `cboard_migrator`/`cboard_runtime` roles and a `cboard` database. It then writes `.env` with a
   random session secret and dev mint token. An existing `.env` is never changed, so a database
   you configured yourself keeps working.
3. Starts that cluster if it is stopped. Stops the background graph API from `npm run graph:up`,
   because the app serves the same API and `/mcp` on port 5394, so agents stay connected.
4. Builds the server, applies migrations, and seeds the development users and projects if they are
   missing. The agent PAT goes to `.local/cboard.pat`.
5. Prints the sign-in link and dev mint token, then runs `npm run dev` (or `npm run dev:lan` for
   mobile). Stop it with Ctrl+C.

To sign in, open the printed link, which fills in the owner's principal ID, and paste the dev mint
token. PostgreSQL is found through `CBOARD_PG_BIN`, the standard Windows install path
(`C:/Program Files/PostgreSQL/17/bin`), or `PATH`. For mobile setup (trusting the local
certificate once per device), see [Testing on a tablet or phone](#testing-on-a-tablet-or-phone).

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
The application server also uses the runtime URL; the development seed uses the owner
URL. Keep passwords out of command history.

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

## Local application startup

`npm start` (see [Quick start](#quick-start)) runs every step below. Use the individual
commands when you manage the database yourself or need one step on its own.

To configure the database yourself, copy `.env.example` to `.env` before the first `npm start`,
configure the owner/runtime URLs for a dedicated development database, and set
`CBOARD_API_SESSION_SECRET` to a random value of at least 32 bytes. Set
`CBOARD_API_DEV_MINT_TOKEN` to a separate random value to enable local session minting. With
that variable unset, the server has no dev login route. No inference service is used.

```sh
npm run migrate
npm run dev:seed
npm run dev
npm run dev:smoke
```

Migration, seed and dev scripts load `.env` and build their required packages.
The dev command builds the server, then starts Vite at
http://127.0.0.1:5393 and the API at http://127.0.0.1:5394, both on loopback.
`GET /healthz` returns 200 only while the database query succeeds, otherwise 503.
Stopping development terminates both children. The API drains HTTP requests on
SIGINT/SIGTERM, bounds the drain to five seconds, then closes its database pool.

The seed reserves these UUIDv7 IDs exclusively for named development fixtures:

| Fixture | UUID |
| --- | --- |
| Owner | 019a4000-0000-7000-8000-000000000001 |
| Editor | 019a4000-0000-7000-8000-000000000002 |
| Viewer | 019a4000-0000-7000-8000-000000000003 |
| cboard (private) | 019a4000-0000-7000-8000-000000000011 |
| cboard dev public | 019a4000-0000-7000-8000-000000000012 |
| cboard dev agent client | 019a4000-0000-7000-8000-000000000021 |
| Private project grant | 019a4000-0000-7000-8000-000000000022 |

All three users are project members and legacy workspace members. Existing rows,
including revoked memberships and grants, are preserved. Each seed run adds one
new random PAT valid for 30 days, using `newId()` for its token record. Only its
SHA-256 hash is stored; the plaintext is printed once. Treat the terminal output
as a secret. A reserved ID collision with an unrelated project/client/grant aborts
the transaction. Seed requires the project/access migrations.

For a browser session, open http://127.0.0.1:5393 and use its existing login screen,
or POST `/v1/dev/session` through that origin with JSON
`{"principal_id":"019a4000-0000-7000-8000-000000000001"}` and header
`x-cboard-dev-mint-token: <your configured mint token>`. The response sets the
session cookie and returns `csrf_token`; send that value as `x-cboard-csrf` on
mutations. Substitute the editor/viewer ID to exercise those identities.
`dev:smoke` checks database health, mints the owner's session and reads legacy
workspace membership without printing credentials. PAT routes such as MCP and
graph routes are mounted by the production entry point. The web app has one shell with three
views per project: whiteboards (`/projects/{id}/boards`), the read-only knowledge graph
(`/projects/{id}/graph`, the home page) and generated documents (`/projects/{id}/docs`). The
preserved evidence workflow is at `/legacy`. See `apps/web/README.md`.

For a direct server launch after building:
`node --env-file=.env apps/server/dist/main.js`.
The importable `@cboard/server` factory has no startup side effects; callers own
the supplied database and the returned HTTP server's lifecycle.

### Testing on a tablet or phone

`npm run start:mobile` does the whole startup and then runs `npm run dev:lan`. Use `dev:lan`
directly when the database is already migrated and seeded. `dev:lan` runs `npm run dev` with the
site served over HTTPS on this machine's Wi-Fi address (the board needs a secure context). On first use it creates a private local
CA and a server certificate in `.local/lan-tls/` with OpenSSL (Git for Windows ships one), and
while it runs it serves only the CA certificate at `http://<lan-ip>:5395/cboard-dev-ca.crt`.
On an iPad or iPhone, open that link in Safari, install the downloaded profile (Settings >
Profile Downloaded), then enable full trust under Settings > General > About > Certificate
Trust Settings. Open the printed `https://<lan-ip>:5393` address and sign in as usual; the mint
token is still required. Plain `http://127.0.0.1:5393` is not served in this mode; use
`https://127.0.0.1:5393` on this machine. The API stays on 127.0.0.1 behind Vite's proxy.
Windows may ask to allow Node.js on private networks; networks with client isolation (many
campus or guest Wi-Fi) block device-to-PC traffic. Override the address with `CBOARD_LAN_IP`.
Remove the CA from the device when testing is done.

### Graph and agent connection

Migrations 004–006 add project memberships, scoped/revocable hashed PATs and the
typed graph. Humans only read graph content. Agents submit atomic contributions
through the deterministic Reviewer; conflicts return structured details and apply
nothing. No model calls occur in the application.

Claude Code connects automatically through the committed, token-free `.mcp.json`. Its
`headersHelper` runs `scripts/graph-up.js --headers`, which starts the repo-local
PostgreSQL and the API when needed and reads the PAT from the ignored
`.local/cboard.pat`, then from `$CBOARD_PAT`. The script reissues a dev PAT through `dev:seed` when the stored
one is rejected. `npm run graph:up`, `graph:status` and `graph:down` manage the same
stack by hand. `npm start` stops it for you; stop it yourself (`npm run graph:down`) before
`npm run dev`, which uses port 5394 too. The dev API serves the same `/mcp`, so agents stay
connected while the app runs.

For other clients, use this **example** in a private client configuration, substituting
the PAT through the environment. Do not commit a token-bearing configuration:

```json
{
  "mcpServers": {
    "cboard": {
      "type": "http",
      "url": "http://127.0.0.1:5394/mcp",
      "headers": { "Authorization": "Bearer ${CBOARD_PAT}" }
    }
  }
}
```

Read tools: `list_projects`, `get_project`, `query_graph`, `get_graph_node`,
`query_graph_edges`, `graph_paths`, `graph_changed_since`, `graph_activity`, `render_view`.
Contribution tools: `submit_contribution`, `get_contribution_status`. Queries
support status/type/layer/derivation filters, exact namespace/client keys,
direction/relation filters and bounded continuation. Graph/detail/view results
are untrusted project data. MCP authenticates with a bearer token; browser reads use the
existing development session. Anonymous access includes only hand-written nodes marked public
(#192): a member with editor rights or above marks them with
`PUT /v1/projects/:id/nodes/:nodeId/visibility` (`{"public": true}`, session and CSRF), and an
agent with `public: true` on a node or revision in `submit_contribution` (warning
`PUBLIC_NOT_ALLOWED` when not allowed). Repository-derived content stays hidden even in public
projects and can never be marked public.
Since #193, an MCP call without a token, or with a token for another project, may read a public
project with exactly the anonymous reader's rights. A tokenless call to a protected tool
(`whoami`, contributions, AI board writes, journal tools) gets 401 with a Bearer challenge. An
invalid or expired token always gets 401 and is never treated as anonymous. Tokenless `POST /mcp`
requests are limited to 60 per minute per IP (`CBOARD_RATE_LIMIT_MCP_PUBLIC_IP`); a limited
request gets 429 with `Retry-After`. A tokenless body must arrive within 10 s, else 408
`REQUEST_TIMEOUT`. Tokenless `GET /v1/graph/*` requests (no `Authorization` header and no session
cookie) are limited to 120 per minute per IP (`CBOARD_RATE_LIMIT_GRAPH_PUBLIC_IP`). IPv6 clients are
counted per /64 prefix; IPv4-mapped IPv6 counts as the IPv4 address.

After exporting `CBOARD_PAT` from the seed output, import committed repository
documentation and code (the checkout roots must be clean for code sync):

```sh
node scripts/dist/migrate-cboard.js --project 019a4000-0000-7000-8000-000000000011 --repo . --server http://127.0.0.1:5394 --token-env CBOARD_PAT
npx @codyn06/cboard sync --project 019a4000-0000-7000-8000-000000000011 --repo . --server http://127.0.0.1:5394 --token-env CBOARD_PAT
```

The extractor reads tracked commit blobs with tree-sitter, submits through the
authenticated API, preserves per-commit provenance, and supersedes disappeared
entities. Repeating the same snapshot creates no revisions. Relative imports
are extracted; same-file lexical calls/references/implements are labelled inferred.
Each contribution is atomic; earlier successful chunks remain if a later chunk
conflicts, and a rerun reconciles against server state. No server repository
credentials, model downloads, inference or automatic commit hooks are used.

The graph UI provides type/layer/derivation toggles, a shape-and-colour legend,
contradiction highlighting, provenance details, neighbour expansion and polling.
Requirements, Research, Plan and Handoff views are read-only and export Markdown.
The separate Claude Code client/model-service test is deferred by the owner.

### Running the published CLI inside this repository

Inside this checkout, `npx @codyn06/cboard@<version>` runs the workspace package
(`packages/code-context`) whenever its version matches, not the copy on npm. If
`packages/code-context/dist` was built before your last pull, old code runs. Rebuild it with
`npx tsc -b packages/code-context`, or run the npm copy from outside the workspace:
`npx --prefix "$TMPDIR" @codyn06/cboard@latest <command>` (PowerShell: `--prefix "$env:TEMP"`).

## Packages

| Package                      | Purpose                                                          |
| ---------------------------- | ---------------------------------------------------------------- |
| `packages/contracts`         | Records, envelope, receipts, reason codes, validator/evaluator seams |
| `packages/authorization`     | Cedar policy set and evaluator (cedar-wasm) behind an interface   |
| `packages/postgres`          | Migrations, append-only store, transaction adapter (private)      |
| `packages/access`            | Graph Cedar policy, project grants and hashed PAT authentication |
| `packages/graph`             | Typed revisions, provenance, bounded reads, deterministic Reviewer and views |
| `packages/mcp`               | Stateless graph MCP and authenticated graph HTTP routes |
| `packages/code-context`      | Deterministic tree-sitter extractor and contribution CLI |
| `packages/api`               | `node:http` API: sessions, CSRF/origin checks, board and evidence routes |
| `packages/board-protocol`    | Board sync wire protocol shared by server and client |
| `packages/board-sync`        | WebSocket board relay with PostgreSQL element rows |
| `packages/board-snapshot`    | Headless Chromium page that renders board snapshots as SVG |
| `packages/ingest`            | Source ingestion (URL, paste, upload) for the evidence workflow |
| `packages/ink`               | Pen ink capture, digest and IndexedDB store with sync |
| `packages/operation-service` | The only semantic writer: the 15 named operations                 |
| `apps/server`                | Local API/MCP startup and database health |
| `apps/web`                   | React + Vite web app: boards, graph, documents (see its README) |
| `prototypes/mvp`             | Throwaway MVP prototype (not production; see its README)          |
