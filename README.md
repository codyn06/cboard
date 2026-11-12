# cboard

cboard is a browser-based workspace where people and external AI agents collaborate. Each project has one or more human whiteboards, AI whiteboards that agents build from them, and a typed knowledge graph written only by agents (humans view it and read generated document views: PRD, research summary, plan, handoff). External agents connect over MCP; public projects are readable by anyone. These are requirements; most are not built yet (Phase 0 and 1 delivered the operation service, revisions, Cedar authorization and an evidence loop).

See `docs/product-definition.md` for requirements, `docs/decisions/product-redefinition-2026-11-02.md` for owner decisions (D-1..D-21), `docs/plans/local-milestone.md` for the plan, and `AGENTS.md` for conventions.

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
are untrusted project data. MCP uses bearer auth only; browser reads use the
existing development session. Anonymous access includes only public non-repository
content. Repository-derived content stays hidden even in public projects.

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

## Connect another repository

Any repository can use a cboard project the way this one does (MCP registration, session
hooks that show the graph brief, graph-first agent guidance, code sync). Create the
project in the web app, then run this in the target repository (no cboard checkout needed):

```sh
npx @codyn06/cboard connect --project <project-uuid> [--server <https url>]
# options: --repo <path> --no-hooks --no-agents --no-skill --strict --codex
```

Or install the command once (`npm i -g @codyn06/cboard`) and use `cboard connect --project <project-uuid>`,
`cboard sync` and `cboard check` directly. From a cboard checkout (development) the old form still
works: `node <cboard-checkout>/scripts/cboard-connect.js --project <project-uuid>`.

The server defaults to the hosted service; it is named in one place
(`scripts/cboard-kit/config.js`). The command:

- writes `.cboard.json` (`server`, `projectId`, `tokenFile`, `tokenEnv`; no secrets), keeping
  other keys. `CBOARD_GRAPH_URL` and `CBOARD_PROJECT_ID` override it at run time. The token is the
  `tokenEnv` variable when that is not `CBOARD_PAT`, else the repo `tokenFile`, else `$CBOARD_PAT`;
- copies the dependency-free kit into `.cboard/` (generated files, do not edit; rerun to update);
- sets only `mcpServers.cboard` in `.mcp.json` and adds `cboard` plus two SessionStart hooks
  (connection check and brief) to `.claude/settings.json`; other servers, hooks and keys are
  untouched. If you edited the cboard entry yourself, `url` and `headersHelper` are kept (and
  reported) unless they look generated or you pass `--server` (for `url`);
- inserts a `<!-- cboard:start -->` block in `AGENTS.md`: short rules for any agent (orient with
  ranked `query_graph`; link every new node with a specific relation such as `answers`,
  `implements`, `tests`, `supports`; supersede the previous status node; real commit SHAs; read the
  `warnings` of `submit_contribution`; `graph_guide`, `graph_health` and the `/mcp__cboard__orient` and
  `/mcp__cboard__record` prompts) plus how to sync. Text outside the markers is never touched. Other
  agents (Codex, Cursor) rely on this block;
- installs the Claude Code skill `cboard-graph` at `.claude/skills/cboard-graph/SKILL.md`: the
  orient, contribute, check-warnings, health-check workflow with a relation cheat-sheet and worked
  `submit_contribution` examples. It carries a generated-file note with a content hash. Reruns
  refresh a copy that is still unmodified; a copy you edited is kept and reported. `--no-skill`
  skips it;
- writes a marked `# cboard:start` ... `# cboard:end` block to `.gitattributes` that keeps the
  generated files (`.cboard/**`, `.cboard.json`, `.mcp.json`, the skill) on LF, so Windows
  `core.autocrlf` does not warn on `git add`. Lines outside the markers are never touched;
- adds the token file to `.gitignore` and warns (exit 1 with `--strict`) if Git tracks it. It
  never reads or prints the token.

`.cboard.json` is tracked, so it cannot send your token just anywhere: `tokenFile` must be a
relative path inside the repository, `tokenEnv` must look like `CBOARD_*`, and a server other
than the default hosted one is refused unless you trust it outside the repository by exporting
`CBOARD_TRUSTED_SERVERS=<origin>[,<origin>]` (or `CBOARD_GRAPH_URL`). Non-local servers must use
https. Note that `CBOARD_GRAPH_URL` is global: exporting it for local cboard development
repoints the `.mcp.json` URL of every connected repository.

The SessionStart brief ends its header with a one-line graph health summary when the server's
`graph_health` tool reports gaps, for example `graph health: 12 unlinked knowledge nodes, 3 open
items unchanged 7+ days; run graph_health for examples`. It is silent when nothing needs attention,
when the server is too old to have the tool, and on any failure (short timeout; the hook never fails).

Rerunning updates the kit (the new package version is recorded in `.cboard/package.json`) and
changes nothing else when nothing changed. If a `CLAUDE.md` exists without an `@AGENTS.md` import,
connect prints a one-line suggestion; it never edits `CLAUDE.md`. Create a token with the **Agent
tokens** button (scopes graph:read, graph:contribute, graph:context) and save it to `.cboard/token`.
Code nodes sync with the same package, which reads `.cboard.json` and the repo token file itself:

```sh
npx @codyn06/cboard sync
```

Against a local development graph add the address: `npx @codyn06/cboard sync --server
http://127.0.0.1:5394` (the token comes from `.local/cboard.pat`). This repository's `.cboard.json`
names `.local/cboard-hosted.pat`, so the plain command syncs to the hosted graph here too.

Codex has no hooks here; `cboard connect --codex` prints this snippet for `~/.codex/config.toml`
(export the token as `CBOARD_PAT`; key names follow the Codex streamable-HTTP MCP format; check the
current Codex docs if it does not connect):

```toml
[mcp_servers.cboard]
url = "https://cboard-fij7.onrender.com/mcp"
bearer_token_env_var = "CBOARD_PAT"
```

This repository is connected the same way (`.cboard.json` also sets `releaseBranch` and
`statusNodeFile`, which enable the release-lag line and a pinned status node in the brief).

## Hosted mode

`CBOARD_HOSTED=1` runs the server for a TLS-terminating host (Render, Fly, a VM behind a proxy).
One process on one port serves the web app (`apps/web/dist/site`, SPA fallback), `/v1`, `/ws`,
`/mcp` and `/healthz`. Without the flag nothing changes: loopback bind, no web serving.

| Variable                    | Meaning                                                                                       |
| --------------------------- | --------------------------------------------------------------------------------------------- |
| `CBOARD_HOSTED`             | `1` enables hosted mode; unset or `0` is local mode; any other value is refused.                                                                    |
| `PORT`                      | Listen port on `0.0.0.0` (falls back to `CBOARD_API_PORT`, then 10000).                       |
| `CBOARD_PG_RUNTIME_URL`     | Runtime-role database URL. Must carry `sslmode=verify-full` or `verify-ca`.                   |
| `CBOARD_PG_CA_CERT`         | PEM of the CA that signs the database certificate (literal `\n` escapes accepted). Required unless the URL has `sslrootcert`. |
| `CBOARD_API_SESSION_SECRET` | At least 32 bytes.                                                                            |
| `CBOARD_WEB_ORIGIN`         | Public origin, `https://` only, no path. Cookie/WS origin check; MCP Host and Origin allow-list. |
| `CBOARD_WEB_EXTRA_ORIGINS`  | Optional comma-separated extra `https://` origins (Origin allow-list only).                   |
| `CBOARD_WEB_DIST`           | Built web app directory (default `apps/web/dist/site`; the image sets `/app/apps/web/dist/site`). Setting it also turns on static serving in local mode. |
| `CBOARD_SNAPSHOTS`          | Hosted default is off (no Chromium); set `on` to enable.                                      |
| `CBOARD_SUPABASE_URL`       | `https://<ref>.supabase.co` (Supabase Auth, #29). Required in hosted mode.                    |
| `CBOARD_SUPABASE_PUBLISHABLE_KEY` | Publishable (or legacy anon) key; sent to the browser to start sign-in. Required in hosted mode. |
| `CBOARD_SUPABASE_SECRET_KEY` | Server-only secret (or service_role) key, used only to create invitees' accounts. Required in hosted mode. |
| `CBOARD_AUTH_EMAIL_SIGNIN`  | `1` shows email + password and emailed-link sign-in (needs SMTP); unset or `0` hides them (default); any other value is refused. |

`secureCookies` is always on in hosted mode. The server refuses to start (clear message, non-zero
exit, no secret or database URL in the message) when: `CBOARD_API_DEV_MINT_TOKEN` is set to any
value; the database URL lacks `sslmode=verify-full`/`verify-ca` (`require` encrypts without
verifying the certificate, so it is refused too) or neither `CBOARD_PG_CA_CERT` nor `sslrootcert`
is given (Supabase's pooler chains to Supabase's own root CA, so pass that CA's PEM in
`CBOARD_PG_CA_CERT`; the server then builds the pool's `ssl` object itself, with
`rejectUnauthorized: true`, skips the server-name check only for `verify-ca`, and removes the
`ssl*` URL parameters so they cannot override it);
`CBOARD_SECURE_COOKIES` is `0`, `false` or `off`; the session secret is under 32 bytes;
`CBOARD_WEB_ORIGIN` is missing, not https or not a bare origin; or `CBOARD_WEB_DIST` has no
`index.html`. `/v1/dev/session` therefore answers 404.

### Sign-in and invitations (#29)

People sign in with Supabase Auth (GitHub, Google, email and password, or an emailed link). The
browser sends the Supabase access token once to `POST /v1/auth/session`; the server verifies it
against the project's JWKS (ES256; issuer, audience `authenticated`, expiry), maps it to a cboard
user and sets the usual `cboard_session` cookie. The browser then drops its Supabase session.

Access is invite-only and enforced in the database (migration 009): an account signs in only if
its email was invited to a project or pre-provisioned. Owners and admins invite from **Share
project**: the server creates the invitee's Supabase account (email confirmed, no password) and
the invitee signs in with GitHub or Google using that address. No email is sent and no sign-in
link is handed to the inviter (a link would let them sign in as the invitee). Removing
a member takes effect on their next request. Public projects stay readable without signing in.

Supabase settings: turn off open sign-up, set the Site URL to `CBOARD_WEB_ORIGIN` and allow the
redirect `<origin>/auth/callback` (locally `http://127.0.0.1:5393/auth/callback`). To bind the
owner's email to their existing user id on a new hosted database:

```sh
CBOARD_PG_OWNER_URL='<migrator URL>' node scripts/hosted/provision-user.js --email <owner email> --user-id <owner user id>
```

To copy a local project to the hosted database once (#32), run `npm run hosted:copy-project`. It
reads from the local `CBOARD_PG_OWNER_URL` (`.env`) and writes to the hosted migrator URL.

```sh
npm run hosted:copy-project -- --project <id> --owner <owner user id> \
  --target-url-file .local/supabase-migrator-url.txt [--dry-run | --verify-only]
```

Ids are preserved, and the project's local human users become the owner. Local agent grants,
tokens, invitations and other members are not copied. The import is a single transaction that
switches off the default-board and element insert triggers while it runs, then switches them back
on. Afterwards the script compares row counts and content digests with the source and runs a graph
query as the owner. Running it again against an identical copy does nothing. If the hosted copy
differs from local, the script reports the differences and writes nothing.

### Deploying (#30)

The `production` branch is what runs on the hosted site. A push to it runs
`.github/workflows/deploy.yml` in three stages. First the full checks. Then the Supabase
migration, run by `npm run supabase:migrate:ci` with lockdown and grant check. Last, the Render
deploy hook for that commit. If any stage fails, every later stage is skipped. Releases, hotfixes,
dry runs and the required secrets are described in [docs/runbooks/release.md](docs/runbooks/release.md).
Direct pushes to `production` are refused by `.githooks/pre-push`.

`/mcp` and `/v1/graph/*` check the `Host` header against the public host and the `Origin` header
against the allowed origins' hosts (port-agnostic). A request with no `Origin` passes, because
non-browser MCP clients send none; those requests still need a bearer token.

In hosted mode static responses also carry `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`,
`Content-Security-Policy: frame-ancestors 'none'` and `Strict-Transport-Security: max-age=31536000`
(a full CSP is later work). Dotfiles are never served.

```sh
docker build -t cboard:hosted .
docker run --rm -p 10000:10000 \
  -e CBOARD_PG_RUNTIME_URL='postgres://<runtime-role>:<password>@<host>:5432/<db>?sslmode=verify-full' \
  -e CBOARD_PG_CA_CERT="$(cat <path-to-database-ca.pem>)" \
  -e CBOARD_API_SESSION_SECRET='<32+ random bytes>' \
  -e CBOARD_WEB_ORIGIN='https://<your-public-host>' \
  cboard:hosted
```

The image is multi-stage on `node:24-bookworm-slim` pinned by digest, runs as the `node` user and
contains no Chromium. The TLS proxy in front must forward the original `Host` header.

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
