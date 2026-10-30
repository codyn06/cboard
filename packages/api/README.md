# @cboard/api

Node `node:http` HTTP API for the Phase 1 evidence loop. No framework and no
dependencies beyond workspace packages and `node:crypto`.

**This package has development sessions only. It is NOT production
authentication.** A session proves that this server minted a cookie for a
principal; there is no password, SSO, MFA, rotation, revocation list, or audit of
session issuance. Do not expose it to untrusted networks.

## Wiring

```ts
import { createApiServer } from "@cboard/api";

const server = createApiServer({
  db, // Db over the cboard_runtime role
  service, // OperationService (only submitAsHuman is used)
  sessionSecret: process.env.CBOARD_API_SESSION_SECRET!, // >= 32 bytes, else startup throws
  // allowedOrigins: ["http://localhost:5173"],   // default: the request's own origin
  // secureCookies: true,                          // also Secure whenever the socket is TLS
  // devMintToken: process.env.CBOARD_API_DEV_MINT_TOKEN, // enables POST /v1/dev/session
  // ingest: createIngestHandlers(ingestionService), // from @cboard/api, over @cboard/ingest
});
server.listen(3000, "127.0.0.1");
```

## Development session

1. Set `CBOARD_API_SESSION_SECRET` to at least 32 random bytes, for example
   `node -e "console.log(require('node:crypto').randomBytes(48).toString('base64'))"`.
   Keep it out of git, logs, and shell history. Changing it invalidates all sessions.
2. Mint a session for an existing human workspace member by one of:
   - In-process: `mintSession(sessionKeyFrom(secret), principalId)` returns
     `cookieValue` and `csrfToken`; `serializeSessionCookie` builds the `Set-Cookie`.
   - Over HTTP, only when `devMintToken` is configured:
     `POST /v1/dev/session` with header `x-cboard-dev-mint-token: <token>` and body
     `{"principal_id": "<uuid>", "ttl_seconds": 3600}`. The principal must be an
     active human member of some workspace. The response sets the cookie and
     returns `csrf_token` (the cookie value itself is never in the body). Without
     `devMintToken` the route answers 404.
3. `GET /v1/session` returns `{principal_id, session_id, expires_at, csrf_token}`
   for a valid session; send `csrf_token` as `x-cboard-csrf` on every POST.

Sessions default to 8 hours and cannot exceed 24 hours.

**Development-only limitation (accepted for this milestone).** There is no login,
no password or SSO, no server-side session store, and no revocation list: a cookie is
valid until it expires or the secret changes, and `devMintToken` is a shared secret.
Membership is still re-read from the database on every request, so removing a member
takes effect at once. Production authentication replaces this layer; the cookie and
cross-site protections below are tested and are not development-only.

## What the server trusts

- The `HumanSession` is built only from a verified cookie. No body, header, or
  query value can supply a principal, workspace membership, or actor.
- Membership is read from the database on every request (`Tx.isMember`), so a
  removed member loses access immediately. Non-members and unknown workspaces get
  the same `403 FORBIDDEN`.
- The envelope actor must equal the session principal acting for themselves.
  `OperationService.submitAsHuman` returns `REJECTED UNAUTHENTICATED` (HTTP 401)
  before any transaction, so the idempotency key is not consumed.

## Cookie protections

`cboard_session=v1.<payload>.<hmac>`; HMAC-SHA256 over the payload, compared with
`timingSafeEqual`; payload carries session id, principal, issued-at and expiry;
expired, future-dated, tampered, or duplicate-named cookies are rejected.
Attributes: `HttpOnly; SameSite=Strict; Path=/; Max-Age=<remaining>` and `Secure`
when `secureCookies` is set or the socket is TLS. The server sends no CORS
headers, so cross-origin pages cannot read responses.

## Cross-site protection

Checked before authentication, for every request:

- `Sec-Fetch-Site: cross-site` is refused on any method.
- POST requires an `Origin` in `allowedOrigins` (default: this request's own
  origin) or, when `Origin` is absent, `Sec-Fetch-Site: same-origin`.
  Otherwise `403 CROSS_SITE_REJECTED`.
- POST also requires the `x-cboard-csrf` header, an HMAC bound to the session id
  (`403 CSRF_REJECTED`), and `Content-Type: application/json` on operation routes
  (`415`), which blocks simple cross-site form posts.

A non-browser client must send a matching `Origin` itself; this protects browsers,
not a hostile process holding the cookie.

## Routes

All under `/v1`; all responses are JSON with `cache-control: no-store`.

| Route | Notes |
| --- | --- |
| `GET /workspaces` | `{workspace_ids}`: workspaces where the session principal is an active human member |
| `GET /session`, `POST /session/logout` | session info and CSRF token; clears the cookie |
| `POST /dev/session` | optional dev minting (see above) |
| `POST /operations` | one envelope; body limit 1 MiB (`OPS_BODY_MAX_BYTES`) |
| `POST /operations/batch` | `{"operations": [...]}`, 1..32 entries, 1 MiB total |
| `GET /workspaces/:ws/{sources,snapshots,excerpts,claims,claim-revisions,relationships,reviews,boards,frames,cards,strokes}` | list; `limit` (1..500), `after` id cursor; filters `source_id` (snapshots), `target_relationship_id` (reviews), `snapshot_id` (excerpts), `claim_id` (claim-revisions, relationships), `board_id` (frames, cards, strokes). Snapshot lists omit the body |
| `GET /workspaces/:ws/<slug>/:id` | one current record |
| `GET /workspaces/:ws/snapshots/:id/structure` | the immutable snapshot's parsed block structure and parse issues |
| `GET /workspaces/:ws/relationships/:id/history` | every stored revision of one relationship, oldest first (so a review can be read against the claim revision its relationship revision was bound to) |
| `GET /workspaces/:ws/boards/:id/contents` | board plus frames, cards, strokes |
| `GET /workspaces/:ws/strokes/:id/chunks` | stored raw chunks, `points` spliced verbatim (INV-2); `limit`, `after` = chunk index |
| `POST /workspaces/:ws/ingest/{url,doi,paste,upload}` | see Ingest below |

Unknown query parameters are `400`. There is no route that reaches
`OperationService.submit` (the agent path stays internal): the server
accepts only a `HumanSubmitter` (`Pick<OperationService, "submitAsHuman">`).

### Receipts

The body of `POST /operations` is `{"receipt": <Receipt>}`, unchanged. Status
follows the outcome so a terminal rejection is never a 2xx: ACCEPTED 200;
REJECTED 401 (`UNAUTHENTICATED`), 403 (`AUTHORIZATION_DENIED`, `NOT_VISIBLE`),
409 (`IDEMPOTENCY_KEY_REUSED`), otherwise 422; CONFLICTED 409, or 503 for the
transient `SERIALIZATION_RETRY_EXHAUSTED` (no receipt is stored; retry with the
same key). Replays return the stored receipt.

### Batches

`POST /operations/batch` returns `200 {"results": BatchEntryResult[]}`, one per
entry, in order. Entries run sequentially and the batch **stops at the first
non-ACCEPTED receipt**; later entries are `{"status":"not_attempted","blocked_by":<operation_id>}`.
An infrastructure failure on an entry is `{"status":"transport_error","retryable":true}`
(the outcome is unknown; retry with the same idempotency key) and also blocks the
rest. Each entry is its own transaction and commit: a batch is not atomic. More
than 32 entries is `422 BATCH_LIMIT_EXCEEDED`; membership for every workspace in
the batch is checked before anything runs.

### Ingest

`createIngestHandlers(ingestionService)` returns the `ingest` option for all four routes.
The server does authentication, membership, cross-site checks, CSRF and the wire limit
(16 KiB url/doi, 7 MiB paste, 5 MiB upload) before the handler runs. `url`, `doi` and
`paste` take `application/json` (other types are `415`); `upload` takes the raw file bytes
with metadata in `x-cboard-*` headers. Handlers see only `x-cboard-*` headers, never the
cookie. An unregistered route answers `501 NOT_IMPLEMENTED`. URLs may contain credentials:
nothing here logs them, stores them, or sends them upstream.

The client chooses every identifier and the adapter passes them through unchanged, so a
retry is the same request to the ingestion ledger: `client_request_id` (the idempotency
key, 1..255 characters), `operation_id`, `source_id`, `snapshot_id` (UUIDs) and optional
`expected_source_revision`, `rights`, `retention_notes`. JSON bodies: `url` (`url`),
`doi` (`doi`), `paste` (`text`, `filename`, `media_type`). Unknown fields are `400`.
Upload headers: `x-cboard-client-request-id`, `-operation-id`, `-source-id`,
`-snapshot-id`, `-expected-source-revision`, `-rights`, `-retention-notes`, `-filename`
(percent-encoded).

Hashes, structure and parse issues are always derived on the server. A caller may add
`raw_sha256` (JSON field, or `x-cboard-raw-sha256` on uploads) as a claim about the
received bytes. It is never stored or trusted: a malformed value is `400`, a value that
does not match the server's SHA-256 of the received bytes is `422 RAW_HASH_MISMATCH`,
and in both cases no ledger row is created.

Outcomes (body always `{status, ...}`):

| `status` | HTTP | Meaning |
| --- | --- | --- |
| `incorporated` | 200 | AddSource ACCEPTED; `receipt` included |
| `not_incorporated` | 409/422 | terminal REJECTED/CONFLICTED receipt; `matches` carries duplicate or identity-conflict `SourceMatch` entries (only sources the caller may read) |
| `failed` | 422 | fetch or parse failed before freezing; `retryable: false` |
| `rejected` | 400/403/409 | refused before any fetch: invalid request, not a member, key reused for a different request |
| `not_submitted` | 403 | membership was lost between the request check and the commit; nothing was submitted, no receipt exists, `retryable: false`. The frozen input is kept; if the human is re-added, the same key resubmits it unchanged |
| `in_progress` | 409 | another worker holds the lease; `retryable: true`, `Retry-After` |
| `pending_retry` | 503 | transport, database or serialization failure; the same request retries, `retryable: true`, `Retry-After` |

Membership is enforced again on every retry, so a former member never receives a cached
receipt, failure or content (`403 FORBIDDEN` at the route, `rejected UNAUTHENTICATED` from
the service).

### Errors and logging

Errors are `{"error": {"code", "message"}}`. Unexpected failures return a generic
`500 INTERNAL`; internal messages are never echoed. The server writes no logs.

## Tests

`npm run test:isolated -- tests/integration/api` (needs `CBOARD_PG_BIN`) and
`npx vitest run --project unit tests/unit/api-session.test.ts`. Browser specs:
`npm run test:browser -- --project=web` (disposable PostgreSQL, needs `CBOARD_PG_BIN`).
