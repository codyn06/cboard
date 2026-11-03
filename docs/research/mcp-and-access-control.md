# MCP integration and access control

Status: research, not a decision. Prepared 2026-11-02. All web sources accessed 2026-11-02.

Labels: **Verified (source)** = read in a primary source on the access date.
**Repository observation** = read in this repo. **Recommendation** = my proposal.
**Assumption** = not verified; must be checked before relying on it.

---

## 1. Summary and recommendations

1. **Spec revision.** The latest MCP revision is **2026-07-28**; the previous one is 2025-11-25.
   It is a large break: no protocol sessions, no `initialize` handshake, no GET stream
   (Verified: changelog). Design the server for 2026-07-28 and test against 2025-era clients.
2. **Transport.** Use **Streamable HTTP, single endpoint, stateless**, for dev and hosted.
   Do not build stdio or HTTP+SSE servers. Dev URL `http://127.0.0.1:<port>/mcp`.
3. **SDK.** Use `@modelcontextprotocol/server` 2.4.0 + `@modelcontextprotocol/node` 2.1.2
   (Apache-2.0, Node >= 20; repo is Node 24). It mounts on plain `node:http` with
   `toNodeHandler`. Keep `@modelcontextprotocol/sdk` 1.32.2 (MIT) as a fallback.
4. **Auth, dev.** Personal access tokens (PAT) in `Authorization: Bearer`, hashed in
   Postgres, scoped to (user, project grant), revocable, checked on every request. Works
   with Claude Code, Codex CLI, Cursor, VS Code. It does **not** work for claude.ai
   connectors or ChatGPT on localhost (both need a public URL; see section 3).
5. **Auth, hosted.** The MCP server is an OAuth 2.1 **resource server** with RFC 9728
   metadata, audience-bound tokens (RFC 8707), no token passthrough. Authorization server:
   decision deferred (open question 1); my lean is a small embedded AS supporting
   code+PKCE, **CIMD first and DCR as fallback**, delegating human login to whatever
   identity provider is chosen.
6. **Anonymous public reads.** The spec makes authorization optional and lets `tools/list`
   vary with the credential presented (Verified). Claude and ChatGPT both document a
   mixed/lazy pattern: anonymous requests succeed for public tools; a **401 with
   `WWW-Authenticate` is returned only when a protected tool is called**. Implement exactly
   that, gate in the HTTP layer before the SDK, and make the project (not the connection)
   the unit of public access.
7. **Human-board write prohibition is structural.** No tool targets the human board; the
   operation service refuses agent actors for human-board record kinds; Cedar `forbid`
   backs it; the collaboration server rejects agent-origin updates; an optional DB trigger
   is the last layer. Tool annotations are hints, never security (Verified: spec).
8. **Agent identity** is a tuple, not a user session: (client, on-behalf-of user, project
   grant, scopes, token id). The existing code has `HumanSession` and `submitAsHuman` only;
   an agent path is new work.

Biggest risks:
- Client behavior around 2026-07-28 is **unverified** for all four client families
  (assume they may still speak 2025-11-25; test both eras).
- ChatGPT and claude.ai cannot reach localhost; the first milestone cannot cover them
  without a tunnel (a public HTTPS tunnel exposes the dev box).
- A coarse existing Cedar permit (agents may `propose` on any Resource kind) would allow
  agent proposals against human-board resources unless a forbid is added.

---

## 2. Spec facts (cited)

### 2.1 Revision and changelog
- **Verified** (https://modelcontextprotocol.io/specification/latest resolves to
  `2026-07-28`; changelog https://modelcontextprotocol.io/specification/2026-07-28/changelog):
  - Removes protocol-level sessions and `Mcp-Session-Id` (SEP-2567).
  - Removes `initialize`/`initialized`; each request carries
    `_meta["io.modelcontextprotocol/protocolVersion"]` and `clientCapabilities`
    (SEP-2575). New `server/discover` RPC (servers MUST implement).
  - Replaces the HTTP GET stream and `resources/subscribe` with `subscriptions/listen`.
  - Removes `ping`, `logging/setLevel`, roots list-changed. Removes SSE resumability
    (`Last-Event-ID`).
  - Tasks moved to an extension (`io.modelcontextprotocol/tasks`).
  - Server-initiated requests replaced by Multi Round-Trip Requests (`input_required`).
  - All results carry `resultType`.
  - Required headers `Mcp-Method`, `Mcp-Name` on POST; `x-mcp-header` parameter mirroring.
  - `tools/list` etc. carry `ttlMs` and `cacheScope`.
  - Authorization: RFC 9207 `iss` validation by clients; credentials keyed to issuer;
    **Dynamic Client Registration deprecated in favour of Client ID Metadata Documents**.
  - Deprecated: Roots, Sampling, Logging; HTTP+SSE transport (SEP-2596; minimum 12-month
    deprecation window).
- Previous revision: 2025-11-25.

### 2.2 Transports
Source: https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http
- **Verified:** two standard bindings: stdio and Streamable HTTP. Server exposes one MCP
  endpoint accepting POST; each JSON-RPC message is its own POST; reply is
  `application/json` or a request-scoped `text/event-stream`.
- **Verified:** client MUST send `Accept: application/json, text/event-stream`, and
  `MCP-Protocol-Version`, `Mcp-Method` (and `Mcp-Name` for tools/resources/prompts).
  Server MUST reject header/body mismatch with 400 and error `-32020 HeaderMismatch`.
- **Verified:** servers MUST validate `Origin` (403 if present and invalid); local servers
  SHOULD bind to 127.0.0.1; servers SHOULD authenticate all connections.
- **Verified:** closing the response stream is cancellation. GET/DELETE to the endpoint
  from older clients: respond 405; ignore `Mcp-Session-Id` and `Last-Event-ID`.
- **Verified:** HTTP+SSE (2024-11-05) is Deprecated; new implementations SHOULD NOT adopt it.
- **Verified:** a client supporting both eras tries a modern request first and falls back
  to `initialize` if the 400 body is not a recognized modern error.

### 2.3 Authorization
Sources: https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization ,
.../authorization/authorization-server-discovery
- **Verified:** authorization is **OPTIONAL**. For HTTP transports implementations SHOULD
  conform; stdio SHOULD NOT (use environment credentials).
- **Verified:** MCP server = OAuth 2.1 resource server. It MUST implement RFC 9728
  Protected Resource Metadata, including `authorization_servers` (>= 1). Discovery via
  `WWW-Authenticate: Bearer resource_metadata="..."` on 401, or well-known URI
  (`/.well-known/oauth-protected-resource[/path]`). Clients MUST support both.
- **Verified:** AS must publish RFC 8414 or OIDC discovery metadata. Clients register by
  Client ID Metadata Document (SHOULD be supported), pre-registration, or DCR (MAY, deprecated).
- **Verified:** clients MUST send RFC 8707 `resource` on authorization and token requests;
  servers MUST validate the token audience is themselves; MUST NOT accept or transit other
  tokens (no token passthrough). Token only in `Authorization` header, never the query
  string, on every request.
- **Verified:** 401 for missing/invalid/expired token; 403 `insufficient_scope` with
  `scope=` and `resource_metadata` for step-up; servers SHOULD list all needed scopes in
  one challenge.
- **Verified** (https://modelcontextprotocol.io/specification/2026-07-28/server/tools):
  `tools/list` MUST NOT vary per connection, but "MAY vary by the authorization presented
  on the request". This is the spec basis for showing anonymous callers a smaller tool set.
- **Verified:** clients MUST treat tool annotations as untrusted unless from a trusted
  server; servers MUST validate inputs, enforce access control, rate limit, sanitize outputs.
- **Not stated in the spec pages read:** an explicit rule for "some tools anonymous, others
  authenticated". It follows from authorization being optional plus per-request credentials;
  client behavior is documented separately (section 3).

---

## 3. Client compatibility matrix

Verified from each vendor's docs unless marked. "Header token" = static `Authorization`
header configured by the user.

| Client | Remote Streamable HTTP | localhost URL | Static header/token | OAuth (spec flow) | Registration | stdio |
|---|---|---|---|---|---|---|
| Claude Code | Yes (`--transport http`) | Yes (Claude's lazy-auth doc tests with `claude mcp add --transport http authtest http://localhost:3000/mcp`) | Yes (`--header`, `headers`, `headersHelper`) | Yes (`/mcp`, `claude mcp login`) | CIMD auto-discovered, DCR default, pre-registered `--client-id` | Yes |
| Claude Desktop (config file) | Not via config file: the documented file holds `command`/`args` stdio servers | n/a | n/a | n/a | n/a | Yes |
| Claude Desktop / claude.ai / mobile (custom connectors) | Yes, but connections come **from Anthropic's cloud** | **No**: needs public URL; tunnel for tests | **Beta, limited orgs**: "Request headers" (`static_headers`), shared org-wide | Yes | CIMD (only if AS advertises `client_id_metadata_document_supported` and `none` auth method), else DCR; callback `https://claude.ai/api/mcp/auth_callback` | Local only via desktop extensions (MCPB) |
| Codex CLI | Yes (`url`) | Yes (docs example `http://localhost:3000/mcp`) | Yes (`bearer_token_env_var`, `http_headers`, `env_http_headers`) | Yes (`codex mcp login`) | CIMD and DCR; `--oauth-client-id` pre-registered | Yes |
| ChatGPT (custom MCP / plugins, web) | Yes: SSE and streaming HTTP | **No**: public server or "Secure MCP Tunnel" | Not documented; auth options are OAuth, No authentication, or Mixed | Yes | Static creds if provided, else CIMD, else DCR | No |
| Cursor | Yes (Streamable HTTP and SSE) | Yes (docs example `http://localhost:3000/mcp`) | Yes (`headers`, `${env:VAR}`) | Yes; static `auth` block with `CLIENT_ID` | Static client ID supported; DCR otherwise (**CIMD unverified**) | Yes |
| VS Code (Copilot agent mode) | Yes; tries Streamable HTTP, falls back to SSE | **Unverified** (not stated); expected to work | Yes (`headers`, `${input:id}` secret prompt) | Yes (`oauth.clientId`); DCR/CIMD **not mentioned on page read** | Unverified | Yes |

Sources (accessed 2026-11-02):
- Claude Code: https://code.claude.com/docs/en/mcp (read first 100,000 of 154,700 chars; rest not read)
- Claude connectors: https://claude.com/docs/connectors/building/authentication.md ;
  https://claude.com/docs/connectors/building/lazy-authentication.md ;
  https://claude.com/docs/connectors/building/testing.md ;
  https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp
- Claude Desktop config: https://modelcontextprotocol.io/docs/develop/connect-local-servers
- Codex: https://learn.chatgpt.com/docs/extend/mcp?surface=cli (redirect target of
  https://developers.openai.com/codex/mcp)
- ChatGPT: https://developers.openai.com/api/docs/guides/custom-mcp-server ;
  https://developers.openai.com/apps-sdk/build/auth
- Cursor: https://cursor.com/docs/context/mcp
- VS Code: https://code.visualstudio.com/docs/agents/reference/mcp-configuration

Client notes (Verified unless stated):
- **Claude (all cloud surfaces)** starts OAuth only on an HTTP **401 with
  `WWW-Authenticate`**; a `200` with `isError: true` does not trigger sign-in; a 403 only
  triggers re-auth for `insufficient_scope`. Uses only the first entry of
  `authorization_servers`. Limits: 10 s for discovery/registration/token, 30 s for refresh.
  `resource` in PRM must equal the URL the user entered. Anthropic egress is
  `160.79.104.0/21`. Refresh tokens should rotate for public clients; return `invalid_grant`
  for dead refresh tokens; `/token` must accept form-urlencoded.
- **Claude Code** needs the AS to accept loopback redirects (`http://localhost/callback`
  and `http://127.0.0.1/callback`) with the **port ignored**.
- **Claude connectors** offer "Sign in now / Sign in when needed / No sign in".
- **ChatGPT** treats tools **without `readOnlyHint`** as write actions requiring
  confirmation; supports per-tool `securitySchemes` (`noauth`, `oauth2`), and shows the
  linking UI only when tool metadata declares `securitySchemes` **and** the runtime error
  carries `_meta["mcp/www_authenticate"]`. This differs from Claude (transport 401).
  A server may need to emit both; test. ChatGPT requires `S256` PKCE advertised, and does not
  support machine-to-machine grants. Redirect URI is
  `https://chatgpt.com/connector_platform_oauth_redirect` if the AS supports RFC 9207 `iss`,
  else `https://chatgpt.com/connector/oauth/{callback_id}`.
- For ChatGPT no-auth connectors, end users must still connect individually, per a
  help-center summary seen via search, not read from the article (**Assumption**).
- ChatGPT plan availability for custom MCP is inconsistent across sources; only "Business
  and Enterprise/Edu on web" appeared in an OpenAI help-center search summary. **Assumption.**
- **Protocol revision support for 2026-07-28 in each client: unverified.** No client page
  stated it. Claude's docs link the 2025-11-25 spec. Treat all clients as possibly 2025-era.

---

## 4. Transport decision

**Recommendation: Streamable HTTP only, stateless, one endpoint `POST /mcp`.**

Reasoning:
- All four families support Streamable HTTP; two (claude.ai, ChatGPT) support nothing
  else for remote use. stdio would only serve local clients and would take credentials from
  the environment, losing per-request revocation checks.
- SSE-only transport is Deprecated (Verified). The 2026-07-28 transport has no GET stream;
  server push is `subscriptions/listen` over POST. We do not need push for the milestone.
- Stateless fits `node:http`: the SDK creates a fresh `McpServer` per HTTP request (v2
  `createMcpHandler` factory); nothing is pinned to a process.
- State across calls (contribution status) uses explicit ids returned by tools, as the
  spec's "Stateful Tools" guidance says. Contributions are already database rows with ids.

| Aspect | Local dev (milestone) | Hosted (later) |
|---|---|---|
| URL | `http://127.0.0.1:<port>/mcp` | `https://<host>/mcp` (canonical resource URI, no trailing slash) |
| Bind | loopback only | behind TLS proxy |
| Auth | PAT bearer (5.1) | OAuth 2.1 tokens, audience-bound; PAT may remain for CLI users |
| Host/Origin checks | `localhostHostValidation`, `localhostOriginValidation` | explicit allow-list of hostnames and origins |
| Clients | Claude Code, Codex, Cursor, VS Code | all four, plus claude.ai and ChatGPT |
| Older traffic | answer 405 to GET/DELETE | same, plus optional legacy-era shim |

**Compat caveat (Assumption):** a client still speaking 2025-11-25 sends `initialize` and
may send `Mcp-Session-Id`. The v2 SDK docs reference `@modelcontextprotocol/server-legacy`
and a "Legacy clients" page, which I did not read. Milestone acceptance test: each of the
four clients must list tools and call a read tool. If any fails on handshake, evaluate the
legacy shim or pin `@modelcontextprotocol/sdk` 1.32.2.

---

## 5. Authorization design

### 5.1 Development path: personal access tokens (PAT)

**Recommendation.**
- Owner creates a token in the web UI (dev: via a dev-only endpoint like the existing
  `/v1/dev/session`). Display once. Store only a hash (SHA-256 of a >= 256-bit random
  token, prefix `cbp_`). Never log it. Never put it in a URL (spec forbids query-string tokens).
- A PAT row = (token_id, owner_user, project_id, scopes, label, created_at, expires_at,
  revoked_at, last_used_at).
- Authenticate per request: hash, look up, reject if revoked/expired, load the grant.
  Revocation is effective on the next request. Same pattern as `requireMember` today
  (Repository observation: membership "is read from the database on every request, never
  cached in the cookie", `packages/api/src/server.ts`).
- Resulting principal is an **Agent**: kind `agent`, `on_behalf_of = owner`. A PAT never
  creates a browser session and cannot call `/v1/operations` (the human API).
- Mark in code and docs "dev-only, not production authentication", as `session.ts` does.
- Reject PATs when `Host` is not loopback unless an explicit flag is set.

Clients that can send the header today (Verified): Claude Code `--header`, Codex
`bearer_token_env_var`, Cursor `headers`, VS Code `headers` + `${input:...}`.
Not supported: ChatGPT (no documented header option); claude.ai (beta, limited orgs, shared
org credential: Verified "every member's requests carry the same key", so it cannot identify a user).

### 5.2 Hosted path: OAuth 2.1 resource server

What the MCP server implements (Verified requirements, section 2.3):
1. `GET /.well-known/oauth-protected-resource` and the path-suffixed variant
   `/.well-known/oauth-protected-resource/mcp`, with `resource` equal to the exact URL users
   enter, `authorization_servers` listing the AS issuer first, `scopes_supported`,
   `bearer_methods_supported: ["header"]`.
2. 401 with `WWW-Authenticate: Bearer resource_metadata="...", scope="..."` when a token is
   required but absent/invalid.
3. 403 `insufficient_scope` with the full needed scope set in one challenge.
4. Token validation on every request: signature (JWKS) or introspection, `iss`, `aud`
   equals the canonical MCP URL, `exp`, scopes. SDK `requireBearerAuth` takes
   `verifyAccessToken`, `expectedResource`, `requiredScopes`; `expiresAt` is mandatory
   or it returns 401 (Verified: SDK authorization docs).
5. After token validation, **re-check the grant in Postgres**: the token proves the user
   consented once; the database says whether that consent still stands.
6. No pass-through: never forward the inbound token to another service.

| AS option | For | Against |
|---|---|---|
| External IdP only | Less code; mature | Must support CIMD or DCR, RFC 8707 audience, port-agnostic loopback redirects (many do not); project-grant picker consent UI is product-specific |
| **Embedded minimal AS (lean)** | Full control of consent (project, scopes); CIMD removes registration; tokens bound to project grants; works offline in dev | Security-critical code to own: PKCE, `iss`, refresh rotation, redirect validation, SSRF-safe CIMD fetch |
| Hybrid: embedded AS, human login delegated to an IdP | Consent stays ours, login not | Two systems |

Embedded AS minimum (Verified requirements from MCP/Claude/ChatGPT docs): authorization
code + PKCE `S256` only; RFC 8414 metadata with `code_challenge_methods_supported`,
`token_endpoint_auth_methods_supported` including `none`,
`client_id_metadata_document_supported: true`,
`authorization_response_iss_parameter_supported: true`, and a `registration_endpoint` for
DCR fallback; refresh-token rotation; `resource` carried into `aud`; exact redirect match
for `https://claude.ai/api/mcp/auth_callback` and ChatGPT's URIs; port-agnostic loopback
matching for CLIs; show the redirect host on the consent screen; respond within 10 s.
Milestone scope: **none**; hosted only.

### 5.3 Anonymous access to public projects

Facts:
- Verified: authorization optional; `tools/list` may vary by presented authorization.
- Verified: Claude's "lazy authentication": `initialize`, `tools/list` and public tool calls
  pass without a token; for a protected `tools/call` return **HTTP 401** from the HTTP layer
  **before the MCP SDK** (a tool handler cannot emit it; the SDK wraps results in 200).
- Verified: ChatGPT supports "No authentication" and mixed auth with per-tool
  `securitySchemes`, plus a runtime `_meta["mcp/www_authenticate"]` error.
- Verified: Claude's connector dialog has "No sign in".

**Recommendation: one endpoint, two principal classes.**
1. No `Authorization` header -> principal `anonymous` (no workspace). Allowed:
   `server/discover`, `tools/list` (anonymous view), public-read tools. Each call names a
   `project_id`; the server loads visibility from the database and allows only when the
   project is public. Otherwise respond **401 + `WWW-Authenticate` with
   `resource_metadata`** (so OAuth-capable clients can sign in), and also attach the
   ChatGPT `_meta["mcp/www_authenticate"]` error shape. Combining both is an **Assumption**; test.
2. Valid token -> principal `agent` with grants.
3. Invalid/expired/revoked token -> 401 always (never silently downgrade to anonymous).
4. Anonymous never gets write tools: omitted from the anonymous `tools/list` (UX) and also
   refused at call time (security).
5. Public sharing never grants write (Cedar invariant, 7.4).
6. Rate limit per IP and per project; bounded outputs; do not let shared caches serve
   authorized responses (use `cacheScope: "private"` except for anonymous-identical results;
   `cacheScope` is Verified in the 2026-07-28 changelog).
7. Anonymous reads expose only what the owner marked public (7.4).

Gotcha: a Claude connector set to "Sign in now" forces sign-in at connect if it sees a 401
on `initialize`. Return no 401 for `initialize`, discovery, list, or public-read calls.

---

## 6. Tool and resource design

> **Note 2026-11-02 (owner D-19..D-21), multiple boards.** Added `list_boards(project_id)`
> (boards with id, name, surface, archived, `source_board_ids`) and
> `create_ai_board(project_id, name, source_board_ids)` (agents must name at least one source
> human board of the project; humans may create AI boards without sources). **Amended by
> D-22:** `source_board_ids` is optional for agents too (an agent may create its own AI board);
> if given they must be human boards of the same project. Board tools
> (`read_human_board`, `read_ai_board`, `render_board_snapshot`, `apply_ai_board_ops`) take
> `board_id`. Agents may update/delete agent-created AI-board elements even after a human
> edit (D-20) but only with a fresh `base_version`; human-created elements stay untouchable.
> Sync acknowledgements are specified in D-21.
>
> **Note 2026-11-02 (owner D-15..D-18), tool-set changes.** Removed: `list_documents`,
> `read_document`, `propose_document_edit` and the scopes `docs:read` / `docs:propose`
> (documents are generated read-only views, D-16). Added: `render_view(project_id, view)`
> (`view`: requirements | research | plan | handoff; read-only, bounded, scope `graph:read`;
> agents should normally use `query_graph`). `submit_contribution` /
> `get_contribution_status` stay; contributions auto-apply unless conflicting (D-14) and
> humans do not approve or edit anything (D-17), so `NEEDS_REVIEW` is not a graph state.
> The code-context CLI uses the HTTP API with `submit_contribution`-equivalent batches; no
> `sync_code_context` MCP tool. The table and resource list below are otherwise historical
> where they mention documents.

### 6.1 Principles
- Verified: tool names SHOULD be 1-128 chars from `[A-Za-z0-9_.-]`; deterministic order.
- Every tool takes an explicit `project_id` (the protocol has no session; Verified).
- Outputs bounded (default 50, hard max 200 items; byte cap; `next_cursor`). Repository
  observation: `reads.ts` uses DEFAULT_PAGE 100, MAX_PAGE 500; MCP defaults should be
  smaller because output enters an LLM context.
- Return `structuredContent` plus text (spec SHOULD) and declare `outputSchema`.
- Treat all user-authored text in results as untrusted (prompt injection); wrap it in
  fields marked `untrusted: true` (Recommendation, not spec).
- Annotations are hints (Verified); ChatGPT uses `readOnlyHint` to decide confirmation and
  treats unannotated tools as writes. Default values when omitted are `readOnlyHint=false`,
  `destructiveHint=true`, `idempotentHint=false`, `openWorldHint=true` per the earlier spec;
  **not re-verified for 2026-07-28**. Set all explicitly.

### 6.2 Minimal tool set
Scopes: `project:read`, `board:read`, `graph:read`, `graph:contribute`, `docs:read`,
`docs:propose`, `aiboard:read`, `aiboard:write`. The human whiteboard has **no write scope**.
Annotations shown as R(readOnly) D(destructive) I(idempotent) O(openWorld).

| Tool | Input | Output | Scope | R/D/I/O | Anonymous on public |
|---|---|---|---|---|---|
| `list_projects` | `cursor?` | projects the caller can see (id, title, visibility, grant); anonymous: none (no enumeration) | `project:read` | T/F/T/F | No |
| `get_project` | `project_id` | title, visibility, boards/documents present, caller's effective permissions | `project:read` | T/F/T/F | Yes |
| `read_human_board` | `project_id`, `board_id?`, `since_revision?`, `cursor?`, `detail`: `scene`\|`summary` | elements (id, type, geometry, text, frame, `version`) plus board revision | `board:read` | T/F/T/F | Yes |
| `render_board_snapshot` | `project_id`, `board`: `human`\|`ai`, `board_id?`, `format`: `png`\|`svg`, `region?`, `max_px<=2048` | image content or SVG text plus revision drawn | `board:read` | T/F/T/F | Yes |
| `read_ai_board` | as `read_human_board` | scene with per-element `version` | `aiboard:read` | T/F/T/F | Yes |
| `apply_ai_board_ops` | `project_id`, `board_id`, `ops[]` (create/update/delete; update/delete carry `element_id` + `base_version`), `idempotency_key` | per-op result; stale op: `STALE` + **current element state**; new board revision | `aiboard:write` | F/T/F/F | No |
| `query_graph` | `project_id`, `query`, `node_types?`, `limit<=50`, `cursor?`, `depth<=2` | ranked nodes with provenance ids, `truncated`, `omitted_count` | `graph:read` | T/F/T/F | Yes |
| `get_graph_node` | `project_id`, `node_id`, `expand`: `edges`\|`provenance`, `limit` | node, bounded typed edges, evidence links | `graph:read` | T/F/T/F | Yes |
| `submit_contribution` | `project_id`, `changes[]` (typed ops + `expected_revision`), `rationale`, `sources[]`, `idempotency_key` | `contribution_id`, `state`, review route | `graph:contribute` | F/F/T/F | No |
| `get_contribution_status` | `project_id`, `contribution_id` | state (`SUBMITTED`/`NEEDS_REVIEW`/`APPROVED`/`APPLIED`/`REJECTED`), reviewer role, reasons | `graph:contribute` or `docs:propose` | T/F/T/F | No |
| `list_documents` | `project_id`, `cursor?` | id, title, revision, updated_at | `docs:read` | T/F/T/F | Yes |
| `read_document` | `project_id`, `document_id`, `revision?`, `range?` | bounded Markdown plus revision | `docs:read` | T/F/T/F | Yes |
| `propose_document_edit` | `project_id`, `document_id`, `base_revision`, `edit`, `rationale`, `idempotency_key` | `contribution_id`, state | `docs:propose` | F/F/T/F | No |

Notes:
- `apply_ai_board_ops` is `destructiveHint=true` (deletes/overwrites inside the AI board). It
  is the only direct-write tool and its blast radius is the AI board.
- The two proposal tools are additive and idempotent by `idempotency_key` (matches the
  existing `operations_idempotency` unique index: Repository observation).
- **No tool exists** that accepts a human board id for a write. `apply_ai_board_ops`
  rejects a board whose surface is not `ai` (section 7).
- Do not use Sampling, Roots or Logging (Deprecated). MRTR/elicitation is not needed.
- Stale handling (owner decision 7): the error returns current element state so the agent
  can re-read without another call.

### 6.3 Resources (optional, read-only)
Many clients surface tools better than resources (**Assumption**), so always provide the
tool equivalent.
- `cboard://projects/{project_id}/documents/{document_id}` (Markdown)
- `cboard://projects/{project_id}/graph/nodes/{node_id}`
- `cboard://projects/{project_id}/boards/{board_id}/snapshot.svg`
Resource-not-found uses `-32602` in 2026-07-28 (Verified changelog).

### 6.4 Bounded and scoped graph retrieval
- Query + node-type filter + depth <= 2 + hard cap; never "dump graph".
- Scope is applied **in SQL by the principal's grant** (workspace; optional sub-scope is
  Open Question 6), not by post-filtering.
- Results carry `truncated` and `omitted_count`.
- Connected-repository content and credentials never appear unless the node is marked public (7.4).

---

## 7. Enforcement layers

Goal: external agents can never write the human whiteboard, regardless of prompt, client,
annotations, or buggy tool code. Layers are independent; any one stops the write.

### 7.1 Repository observations
- `OperationService` is the only semantic writer. It exposes `submitAsHuman(raw,
  HumanSession)` and `submitIngestedAsHuman`; there is **no agent-session submit path yet**
  (`packages/operation-service/src/service.ts`; `HumanSession` in `packages/contracts/src/operations.ts`).
- Envelope: `actor {kind human|agent, id, job_id}`, `on_behalf_of`, `authz_context {action
  propose|apply|review|approve, policy_ref, approval_id, grant_ref}`, `targets[] {kind, id,
  expected_revision}`, `idempotency_key` (`envelope.ts`).
- Cedar (`packages/authorization/src/policies.ts`, Phase 0): Humans may do any action in
  their workspace; Agents may `propose` on any `Resource` in their workspace; agents
  `apply` only when `authority_kind == "Auto"`; **forbid** agent `review`; **forbid** agent
  `approve` when `generated_by == principal.pid`; **forbid** agent `apply` when
  `authority_kind == "Manual"`. `Resource` has only `workspace` and `kind`. The action set
  is only propose/apply/review/approve: there is no `read` action.
- **Gap:** the broad agent `propose` permit covers a Board/Stroke/Card resource on the
  human board. It would still need approval and apply, but nothing at policy level says
  "never", so the human-board rule must be explicit.
- `boards` has no human/AI discriminator (columns: title, owner_id, default_mode).
  Recommendation: `surface text NOT NULL CHECK (surface IN ('human','ai'))`, immutable.
- DB runtime role: INSERT/SELECT everywhere, UPDATE only heads/sequences, no DELETE
  (`001_init.sql` header; triggers `deny_mutation`, `heads_advance_by_one`). Good place for a
  last-resort guard.
- API: plain `node:http`; identity only from the verified cookie; CSRF/origin checks
  (`server.ts`, `guard.ts`, `session.ts`). The agent endpoint must be **separate** from
  `/v1/*`, never accept the browser cookie, and the browser API must never accept agent tokens.
- `workspace_members.kind` already allows `agent` with `removed_at`, but holds no scopes,
  client, or grant record.

### 7.2 Layers

| # | Layer | Mechanism | Weak point |
|---|---|---|---|
| L1 | Tool surface | No tool takes a human-board write; no `surface` argument; `apply_ai_board_ops` hard-codes surface `ai` | new tool added carelessly: add a test that enumerates `tools/list` and asserts none maps to human-board write operations |
| L2 | MCP adapter | Resolve `board_id` to `surface`; refuse unless `ai` before any service call; check scope and project grant per request | adapter bug |
| L3 | Operation service | New `submitAsAgent(raw, AgentSession)`. It builds the envelope itself: `actor.kind = "agent"`, `on_behalf_of` from the grant, never from agent input. Operations allow-listed per agent session: AI-board ops and proposal creation only; human-surface record kinds rejected | allow-list wrong |
| L4 | Cedar | Add `Resource.surface` and `forbid (principal is Agent, action, resource) when { resource.surface == "human" && action in [propose, apply, write] }`; add `read`/`write` actions; forbid anonymous non-read. Forbid overrides permit, so it survives later broad permits (same idea as the existing file comment) | missing attribute: evaluate as deny and test for it |
| L5 | Collaboration server | Human-board rooms authenticate connections; agent principals refused at connect; any update with agent origin dropped and logged. Agents never connect to the sync server: MCP goes through the operation service, which writes the AI-board room server-side. The collaboration server does not exist yet (canvas decision reopened) | must exist before real-time ships |
| L6 | Database (optional) | Trigger on human-surface tables rejecting rows whose actor kind is agent | defense only |
| L7 | Audit | `commits.actor` / `on_behalf_of` already persist attribution; alert on denied human-board writes by agents | n/a |

Prompt-independence: L1-L6 consume only structured arguments that are re-validated server-side.

### 7.3 Agent identity and per-request checks
```
AgentPrincipal {
  client_id,       // OAuth client_id (CIMD URL / DCR id) or "pat"
  token_id,        // revocation and audit
  on_behalf_of,    // user who consented or created the PAT
  workspace_id,    // from the grant, never trusted from tool args
  scopes[],        // from the grant row, not only from token claims
}
```
- Table `agent_grants(grant_id, workspace_id, user_id, client_id, scopes, created_at,
  revoked_at)` (Recommendation; extending membership is the alternative; owner/architect decision).
- Each request: authenticate token -> load grant -> `revoked_at IS NULL` -> delegating user
  still holds rights on the project (an agent never exceeds its delegating user) -> Cedar
  -> act. No decision cached beyond one request.
- Workspace isolation: every key already includes `workspace_id` (Repository observation,
  `001_init.sql` header). A `project_id` tool argument is checked against the grant's workspace.
- Revocation: update row -> next request 401/403. Hosted OAuth also revokes refresh tokens.
  Long streams (`subscriptions/listen`, not in the milestone) must re-check or close.
- Existing invariants stay: agents never `review`; no self-approval; incorporation
  authority is not review (INV-9, INV-18).

### 7.4 Sharing safety (public projects)
- Visibility: `private` | `public-read`. Public grants **read only**, never write; Cedar
  forbids anonymous non-read.
- Making a project public must not publish connected private repositories, credentials,
  other boards or projects. Recommendation: **allow-list publication**. Each board,
  document and graph partition has its own `published` flag, default unpublished. The
  "make public" screen lists exactly what will be exposed; repo-derived knowledge is
  excluded unless the owner ticks it per source.
- Knowledge derived from a private repo inherits `private` and is excluded from anonymous
  retrieval in the SQL `WHERE` clause.
- Secrets live in a separate table no MCP tool selects.
- Public -> private takes effect on the next request (visibility read per request;
  anonymous results carry a short `ttlMs`).

---

## 8. Permission matrix

Legend: R read, W write, P propose (contribution review), A approve/apply, `-` none.
"Connection" = transport connected and discover succeeded. "Authorized" = request passed
token/grant checks **for that project and action**. A successful connection says nothing
about authorization.

Columns: HB human board, AB AI board, G graph, D documents, S sharing settings,
RK connected-repo knowledge.

| Principal | HB | AB | G read | G contribute | G approve | D read | D propose-edit | D approve | S | RK |
|---|---|---|---|---|---|---|---|---|---|---|
| Anonymous public reader (browser) | R if published | R if published | R if published | - | - | R if published | - | - | - | - |
| Invited viewer | R | R | R | - | - | R | - | - | - | R only if owner grants |
| Invited editor | R/W | R/W | R | W or P (project mode, Q4) | - | R | W or P (project mode) | - | - | R |
| Owner / admin | R/W | R/W | R | W | A | R/W | W | A | R/W | R/W |
| External agent, anonymous (public) | R if published | R if published | R if published | **-** | - | R if published | **-** | - | - | **-** |
| External agent, authorized for a user | R if grant has `board:read` | R; **W direct** if `aiboard:write` | R | P only | **never** | R | P only | **never** | **-** | **-** unless grant includes |
| Answering assistant (internal, read-only) | R | R | R | - | - | R | - | - | - | R, cites only what asker may see |
| Contribution reviewer, internal role | - | - | R | - | A by policy (criteria undecided) | R | - | A by policy | - | - |
| Contribution reviewer, human | R | R | R | - | A | R | - | A | - | R |

Rules:
1. **Agent HB write = never**, any agent, grant, or scope (L1-L6).
2. **Agent AI-board write is direct**, attributed to the agent, with per-element version check.
3. **Agent graph/document changes require review**; no self-review/approve; incorporation
   authority is never review (INV-9/18).
4. **Effective agent permission = min(grant scopes, delegating user's rights, project visibility)**.
5. Anonymous principals hold no grants; they read only what is published.
6. The answering assistant is bound to the *asking user's* visibility.
7. The internal reviewer is a separate principal kind from external agents; its approval
   authority is undecided (product-redefinition doc, "Not yet decided").
8. "W or P" for invited editors depends on a project mode the owner has not decided.

---

## 9. Local connection walkthrough

Assume the dev API serves `http://127.0.0.1:3000/mcp` and a dev PAT is in
`CBOARD_MCP_TOKEN`. (The PAT endpoint and `/mcp` do not exist yet; this is the target.)
Syntax is **Verified** from the official docs in section 3 unless flagged.

### 9.1 Claude Code (https://code.claude.com/docs/en/mcp)
```bash
claude mcp add --transport http cboard http://127.0.0.1:3000/mcp \
  --header "Authorization: Bearer $CBOARD_MCP_TOKEN"
claude mcp list
```
Shared via repo (no secret in git), `.mcp.json`:
```json
{
  "mcpServers": {
    "cboard": {
      "type": "http",
      "url": "http://127.0.0.1:3000/mcp",
      "headers": { "Authorization": "Bearer ${CBOARD_MCP_TOKEN}" }
    }
  }
}
```
Notes: `${VAR}` expansion works in `url` and `headers`; `type` is required (a `url`-only
entry is treated as stdio); scopes `--scope local|project|user`; project-scoped servers
need interactive approval. Omit the header for anonymous public reads. OAuth later: `/mcp`
or `claude mcp login cboard`.

### 9.2 Codex CLI (https://learn.chatgpt.com/docs/extend/mcp?surface=cli)
`~/.codex/config.toml` (or trusted-project `.codex/config.toml`):
```toml
[mcp_servers.cboard]
url = "http://127.0.0.1:3000/mcp"
bearer_token_env_var = "CBOARD_MCP_TOKEN"
```
Alternatives: `http_headers`, `env_http_headers`. `auth` defaults to `oauth`; use
`codex mcp login cboard` for OAuth. The documented CLI form for HTTP is
`codex mcp add example --url https://mcp.example.com --oauth-client-id my-client`; no
bearer-token flag is shown, so use the TOML.

### 9.3 Cursor (https://cursor.com/docs/context/mcp)
`~/.cursor/mcp.json` or `.cursor/mcp.json`:
```json
{
  "mcpServers": {
    "cboard": {
      "url": "http://127.0.0.1:3000/mcp",
      "headers": { "Authorization": "Bearer ${env:CBOARD_MCP_TOKEN}" }
    }
  }
}
```
`${env:NAME}` works in `url` and `headers`. The docs example uses `localhost`; allow both
hosts in the Host allow-list.

### 9.4 VS Code (https://code.visualstudio.com/docs/agents/reference/mcp-configuration)
`.vscode/mcp.json` (top-level key is `servers`):
```json
{
  "inputs": [
    { "type": "promptString", "id": "cboard-token", "description": "cboard dev token", "password": true }
  ],
  "servers": {
    "cboard": {
      "type": "http",
      "url": "http://127.0.0.1:3000/mcp",
      "headers": { "Authorization": "Bearer ${input:cboard-token}" }
    }
  }
}
```
VS Code tries Streamable HTTP, then falls back to SSE. Flag: a second VS Code page labels
the workspace `.vscode/mcp.json` destination "deprecated in the guided flow"; the reference
still documents it. `code --add-mcp '{...}'` is documented only with a stdio example; the
http form is **unverified**.

### 9.5 Claude Desktop
- The config file (`%APPDATA%\Claude\claude_desktop_config.json` on Windows; Verified:
  https://modelcontextprotocol.io/docs/develop/connect-local-servers) documents only
  `command`/`args` stdio servers. Remote servers go through **Settings > Connectors**
  (custom connectors), which need a public URL.
- For local testing: (a) a stdio bridge such as `mcp-remote` (**unverified**; not read
  from an official page), or (b) a tunnel plus a custom connector with the tunnel `/mcp` URL
  (Verified: Claude's testing page recommends Cloudflare Tunnel or ngrok, and warns the tunnel
  is public so keep authentication on). For the TS SDK Express helper, add the tunnel host
  to `allowedHosts` (our plain `node:http` path needs the equivalent allow-list).

### 9.6 ChatGPT (hosted only for now)
Add the server in ChatGPT's custom MCP/plugins UI with a public HTTPS URL or the "Secure
MCP Tunnel"; choose No authentication / OAuth / Mixed. Menu paths differ across OpenAI
articles; **verify in the UI**.

### 9.7 Smoke tests
```bash
curl -si http://127.0.0.1:3000/mcp -X POST \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/list' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"curl","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
npx @modelcontextprotocol/inspector --cli http://127.0.0.1:3000/mcp --transport http --method tools/list
```
The Inspector form comes from Claude's testing page; its 2026-07-28 support is
**unverified**. Negative tests: wrong Origin -> 403; revoked token -> 401; human board id
-> tool error; anonymous call on a private project -> 401 + `resource_metadata`.

---

## 10. SDK and mounting in plain node:http

### 10.1 Versions (Verified: `npm view` on 2026-11-02; README https://github.com/modelcontextprotocol/typescript-sdk)
| Package | Latest | License | Node |
|---|---|---|---|
| `@modelcontextprotocol/server` | 2.4.0 (modified 2026-10-23) | Apache-2.0 | >= 20 |
| `@modelcontextprotocol/node` | 2.1.2 (peer `server ^2.4.0`) | Apache-2.0 | >= 20 |
| `@modelcontextprotocol/client` | 2.4.0 | Apache-2.0 | >= 20 |
| `@modelcontextprotocol/express` | 2.0.2 | Apache-2.0 | >= 20 |
| `@modelcontextprotocol/sdk` (v1, legacy) | 1.32.2 (peer `zod ^3.25 \|\| ^4`) | MIT | >= 18 |

README: `main` is v2, "the stable release line", implementing 2026-07-28; v1 gets fixes for
at least six months after v2's release (README dates v2 at 2026-07-27); new contributions
Apache-2.0, existing code MIT; schemas via Standard Schema (Zod v4, Valibot, ArkType).
**Recommendation:** pin exact versions (`2.4.0`, `2.1.2`); Node 24 satisfies engines. Check
against the repo's dependency policy (not checked).

### 10.2 Mounting (https://ts.sdk.modelcontextprotocol.io/v2/serving/http.html, /authorization.html)
Sketch based on the documented API shapes; **not compiled**:
```ts
import { createServer } from 'node:http';
import { createMcpHandler, McpServer } from '@modelcontextprotocol/server';
import { toNodeHandler, localhostHostValidation, localhostOriginValidation }
  from '@modelcontextprotocol/node';

const handler = createMcpHandler(({ authInfo }) => {
  const server = new McpServer({ name: 'cboard', version: '0.1.0' });
  registerTools(server, principalFrom(authInfo)); // factory runs per HTTP request
  return server;
});
const mcp = toNodeHandler(handler);
const validateHost = localhostHostValidation();
const validateOrigin = localhostOriginValidation();

createServer(async (req, res) => {
  if (req.url?.split('?')[0] === '/mcp') {
    if (!validateHost(req, res) || !validateOrigin(req, res)) return;
    // our code: authenticate PAT/OAuth (may be anonymous); if the JSON-RPC body is a
    // tools/call for a protected tool and the principal lacks access, send 401 here,
    // BEFORE the SDK; then hand authInfo to the handler.
    return void mcp(req, res);
  }
  /* existing /v1/* routes */
}).listen(3001, '127.0.0.1');
```
Facts (Verified, SDK docs): the handler does not check Host, Origin or tokens itself;
`requireBearerAuth` exists for Express and for web-standard hosts; `mcpAuthMetadataRouter`
serves RFC 9728 metadata; `ctx.http.authInfo` reaches tool handlers; `scopeChallenge` /
`requireScopes` give per-tool scope checks returning 403 `insufficient_scope`. Because
cboard uses plain `node:http`, write the PAT/OAuth verification and the well-known routes
ourselves (small), or use the web-standard `requireBearerAuth` on a `Request`.
**Assumption:** the Node adapter accepts a body already read for the 401 gate; otherwise
re-wrap the request. Prototype this first. Annotations go in
`registerTool(name, { title, description, inputSchema, outputSchema, annotations }, fn)`;
`openWorldHint` is not on the docs page read; check the API reference.

Placement (Recommendation): new package `packages/mcp` depending on
`@cboard/operation-service`, `@cboard/authorization`, and the read layer; mounted beside
`packages/api` so there is **one writer** (the operation service).

---

## 11. Milestone vs later

**First (local dev) milestone**
1. `POST /mcp` Streamable HTTP, stateless, SDK v2, loopback bind, Host/Origin validation.
2. PAT creation (dev endpoint), per-request grant check, revocation.
3. Read tools: `list_projects`, `get_project`, `list_documents`, `read_document`,
   `read_human_board`, `read_ai_board`, `render_board_snapshot` (SVG first), `query_graph`,
   `get_graph_node`.
4. Write tools: `apply_ai_board_ops` (stale-version rejection), `submit_contribution`,
   `get_contribution_status`, `propose_document_edit`. If time-boxed: reads + AI-board write
   first; proposals depend on the contribution-review work.
5. Enforcement L1-L4 with tests; L5 when the collaboration server exists; L6 optional.
6. Visibility flag, anonymous principal, 401 gating (testable locally with Claude Code,
   Codex, Cursor, VS Code, without OAuth).
7. Acceptance tests with the four client families (claude.ai/ChatGPT only via tunnel, if
   the owner accepts the exposure).

**Later (hosted)**
- OAuth resource server and AS (embedded or external), CIMD/DCR, refresh rotation.
- claude.ai and ChatGPT callbacks; ChatGPT `securitySchemes` and linking flow.
- Rate limits, abuse controls, anonymous quotas, audit and grant-management UI.
- Legacy-era (2025-11-25) shim if clients require it.
- `subscriptions/listen` push, Tasks extension for long contributions, MCP Apps.
- Enterprise Managed Auth (Claude) if organizations are targeted.

---

## 12. Open questions for the owner

1. **Hosted identity:** embedded minimal OAuth authorization server (my lean) or an
   external IdP? Which human login method (email link, GitHub, Google)?
2. **Token granularity:** one grant per project (default) or per account?
3. **Anonymous agents:** unlimited public reads, or rate-limited per IP / sign-in above a rate?
4. **Editor semantics:** do invited editors' own graph/document changes bypass review while
   agent changes always go through it?
5. **Auto-approval:** which contribution kinds may the internal reviewer approve without a
   human? Currently undecided.
6. **Graph scoping:** whole-project grants only, or sub-scopes (collection/tag)?
7. **Public-sharing boundary:** confirm allow-list publication and that connected-repo
   knowledge is excluded from public by default.
8. **Tunnel policy:** may we use Cloudflare/ngrok tunnels to test claude.ai/ChatGPT during
   the local milestone (it exposes the dev server; authentication stays on)?
9. **ChatGPT plan:** which plan does the owner have? Custom MCP eligibility is unclear.
10. **Boards:** confirm an immutable `surface` (human|ai) discriminator, and whether AI-board
    edits are ledgered through the operation service or live only in the collaboration room.
11. **Snapshots:** is PNG/SVG rendering required in the milestone, and rendered where
    (server-side headless vs client-exported)?
12. **Token storage:** is it acceptable that dev PATs live in env vars and client config files?

---

## 13. Unverified items

- Whether any of the four client families sends the 2026-07-28 request shape today.
- v2 SDK legacy-era behavior; the exact handler and gating code (not compiled).
- Default annotation values in 2026-07-28 (taken from the earlier spec).
- Claude Code MCP page: last 54,700 of 154,700 characters not read.
- Cursor and VS Code CIMD support; VS Code localhost; `code --add-mcp` for the http type.
- ChatGPT plan availability and exact UI path; ChatGPT static-header support (not documented).
- `mcp-remote` for Claude Desktop.
- Whether Claude's transport 401 and ChatGPT's `_meta` error can be combined in one response.
- MCP security-considerations page (token passthrough, CIMD SSRF) not read in full.
- Collaboration server design (not in repo).

---

## 14. Sources (all accessed 2026-11-02)

Spec (modelcontextprotocol.io):
- https://modelcontextprotocol.io/specification/latest (2026-07-28)
- https://modelcontextprotocol.io/specification/2026-07-28/changelog
- https://modelcontextprotocol.io/specification/2026-07-28/basic/transports
- https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http
- https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization
- https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/authorization-server-discovery
- https://modelcontextprotocol.io/specification/2026-07-28/server/tools
- https://modelcontextprotocol.io/docs/develop/connect-local-servers

SDK:
- https://github.com/modelcontextprotocol/typescript-sdk
- https://ts.sdk.modelcontextprotocol.io/v2/serving/http.html
- https://ts.sdk.modelcontextprotocol.io/v2/serving/authorization.html
- https://ts.sdk.modelcontextprotocol.io/v2/serving/sessions-state-scaling.html
- https://ts.sdk.modelcontextprotocol.io/v2/servers/tools.html
- npm registry (`npm view`) for the five packages in 10.1

Clients:
- https://code.claude.com/docs/en/mcp
- https://claude.com/docs/connectors/overview.md
- https://claude.com/docs/connectors/building/authentication.md
- https://claude.com/docs/connectors/building/lazy-authentication.md
- https://claude.com/docs/connectors/building/testing.md
- https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp
- https://learn.chatgpt.com/docs/extend/mcp?surface=cli (Codex)
- https://developers.openai.com/api/docs/guides/custom-mcp-server
- https://developers.openai.com/apps-sdk/build/auth
- https://cursor.com/docs/context/mcp
- https://code.visualstudio.com/docs/agents/reference/mcp-configuration
- https://code.visualstudio.com/docs/copilot/customization/mcp-servers

Repository files read: `packages/api/src/{server,session,guard,reads}.ts`,
`packages/authorization/src/policies.ts`, `packages/operation-service/src/{envelope,service}.ts`,
`packages/contracts/src/operations.ts`, `packages/postgres/migrations/001_init.sql`,
`docs/decisions/product-redefinition-2026-11-02.md`, `docs/cboard_prd.md` (MCP lines),
`docs/invariants.md` (INV-9, INV-18).
