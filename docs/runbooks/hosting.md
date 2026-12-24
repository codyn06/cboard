# Hosting cboard

> **Retired (owner decision, 2026-12-24).** Hosted mode is no longer developed, and its code is not on
> `main`. The commands, scripts and workflows below exist only on the `production` branch. This page is
> kept until the last hosted service is shut down and its data is dealt with. To share a project between
> computers, use a relay: see [the user guide](../guides/using-cboard.md#share-a-project).

Runbook for operators of a hosted cboard. Releases and hotfixes are in [release.md](release.md);
backups are in [backup.md](backup.md).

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
| `CBOARD_RATE_LIMIT_GRAPH_PUBLIC_IP` | Requests per minute per client IP for tokenless `GET /v1/graph/*` (no `Authorization`, no valid session cookie; a forged cookie counts); default 120, `0` removes the rule. Same pattern for the other buckets: `CBOARD_RATE_LIMIT_<AUTH\|MCP\|MCP_PUBLIC\|CONTRIBUTIONS\|UPLOAD>_<IP\|PRINCIPAL\|GLOBAL>`. IPv6 clients count per /64. |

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

### MCP OAuth (#34)

Personal access tokens are the default way an agent signs in to `/mcp`. With `CBOARD_MCP_OAUTH=1`
an MCP client can instead connect with only the `/mcp` URL, through the Supabase OAuth 2.1 server.
Off by default; when off nothing changes. Environment (see `.env.example`):

- `CBOARD_MCP_OAUTH`: `1` to enable. Needs `CBOARD_SUPABASE_URL` (the token issuer is
  `<url>/auth/v1`).
- `CBOARD_MCP_RESOURCE`: the MCP URL, default `CBOARD_WEB_ORIGIN` + `/mcp`. Tokens are accepted only
  when their audience is exactly this URL.

Supabase side (owner, once): enable the OAuth server and dynamic client registration, set the
authorization path to `/oauth/consent`. Run
[`packages/postgres/supabase/mcp-oauth-hook.sql`](../../packages/postgres/supabase/mcp-oauth-hook.sql) in the
Supabase SQL editor with your `/mcp` URL filled in, and register
`public.cboard_oauth_access_token_hook` as the Custom Access Token Hook. Supabase runs hooks only from its
`postgres` database, not from the `cboard` database the migrations write, so this is a separate step.
Then store the same URL in the cboard database with the `INSERT` shown in `.env.example`; the server
compares it with `CBOARD_MCP_RESOURCE` at boot. The consent page lets the person choose one project
and scopes (graph and boards); the grant is stored in cboard, so effective rights are the smaller of the grant and the person's membership.
Connected apps are listed and revoked beside Agent tokens; revoking applies on the next request.

A connection lasts 90 days. After that the app gets 401 from `/mcp`; the person reconnects, which opens
the consent page again. If the OAuth server still remembers the old approval, the page offers
"Remove earlier approval": use it, then start the connection again from the app. If the public URL
changes, update `CBOARD_MCP_RESOURCE`, the URL in the access token hook (rerun the SQL file) and the
`oauth_resource_config` row together; until they match, OAuth tokens are refused. The server logs a
warning at boot when the row and `CBOARD_MCP_RESOURCE` differ.

Users connect with only the `/mcp` URL and sign in on the consent page.

### Deploying (#30)

The `production` branch is what runs on the hosted site. A push to it runs
`.github/workflows/deploy.yml` (on that branch only, not on `main`) in three stages. First the full checks. Then the Supabase
migration, run by `npm run supabase:migrate:ci` with lockdown and grant check. Last, the Render
deploy hook for that commit. If any stage fails, every later stage is skipped. Releases, hotfixes,
dry runs and the required secrets are described in [release.md](release.md).
Direct pushes to `production` are refused by `.githooks/pre-push`.

`/mcp` and `/v1/graph/*` check the `Host` header against the public host and the `Origin` header
against the allowed origins' hosts (port-agnostic). A request with no `Origin` passes, because
non-browser MCP clients send none. Tokenless MCP requests may read public projects only, limited to
60 per minute per IP (#193); every other request needs a bearer token.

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
