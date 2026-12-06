# Stage 1 research inventory (verified against code, 2026-12-06)

Source of truth is the code at the working tree of branch `main` (HEAD 5dc08ee plus uncommitted edits). `docs/` was not trusted.
No production graph writes were made. Graph read: `query_graph` only.

## R1. cboard_create_project and default boards
- `packages/postgres/migrations/011_project_create.sql`: `cboard_create_project(p_actor, p_project, p_title, p_visibility)` (SECURITY DEFINER).
  - Rules: actor must exist in `users` (else CB403); title is trimmed, 1..200 chars (CB400); visibility in {private, public} (CB400);
    advisory lock per actor; an owner may own at most 50 projects (CB409, API text "you can own at most 50 projects").
  - Inserts `projects(id,title,visibility,owner_id)` and `project_members(project_id,user_id,'owner')`.
- Default boards come from trigger `default_boards` (AFTER INSERT ON projects) -> `project_default_boards()` in `007_whiteboards.sql:89-96`:
  inserts two `whiteboards` rows: surface 'human' name 'Human board' and surface 'ai' name 'AI board', `created_by = owner`, `created_by_kind = 'system'`.
  Trigger `seq_init` (AFTER INSERT ON whiteboards) creates the `whiteboard_seq` row.
- SQLite port: do both in the Rust create-project transaction (not triggers), then `whiteboard_seq` insert.

## R2. graph_code_retention
- Read by one active route: `packages/graph/src/read.ts:646` (graph_changed_since / `/v1/graph/.../changes` path), only when the caller reads code context.
  Result adds `retentionGap {boundaryRevision, recover:"full_read"}` when `revision < boundary`.
- Written only by `cboard_compact_code_history` (migrations 017/018) called from `scripts/hosted/*` (hosted-only).
- Decision: keep the table (empty, read-only) so the read path is unchanged; do NOT port compaction (017/018 functions, `graph_code_compactions`).

## R3. WebSocket permission and presence (packages/board-sync, tests/integration/board-sync.test.ts)
- Path `/ws/boards/{boardId}`; protocol v1 (`packages/board-protocol/src/index.ts`). Upgrade is always accepted, failures close with codes:
  4400 bad request, 4401 unauthenticated, 4403 forbidden, 4404 board not found, 4408 hello timeout (10 s), 4413 too large, 4429 rate limited.
- Client messages: `hello{protocol:1,lastSeq|null}`, `ops{clientOpId,elements[1..200]}`, `presence{pointer,selection<=2000,tool}`, `ping`.
  Server messages: `snapshot{boardId,surface,mode,seq,elements,meta}`, `delta{seq,elements,meta}`, `ack{clientOpId,seq,accepted[],rejected[]}`, `perm{mode}`, `presence{peers}`, `pong`, `error{code,message}`.
  Reject reasons: stale, read_only, invalid, too_large, rate_limited.
- Limits: frame 1 MiB, 200 elements per ops, element JSON 262144 bytes, id <= 128 chars, file 5 MiB, project file quota 50 MiB, batch interval 40 ms.
- Permission: `modeFor(role, visibility, archived)` (store.ts:35): role in {owner,admin,editor} => edit; viewer or public project => read; null => no access;
  edit on an archived project/board degrades to read. Re-read on every hello and every ops batch (inside the write transaction); cached at most 5 s;
  idle sockets polled every 2 s; revoked => close 4403 with no ack/snapshot; role change => `perm` push; viewer ops are dropped and each element is rejected `read_only`;
  expired session => close 4401; anonymous read allowed for public projects only; agents never get a socket (Authorization header on board HTTP => 403 BROWSER_ONLY).
- Presence: relayed only (never persisted), coalesced per board every 50 ms (latest state per peer); heartbeat ping every 30 s.
- Exact ties: a human edit beats an agent edit on an AI board and the version is bumped (tests: "exact-tie human vs agent").
- Board DB guards (007): agents cannot write human boards (42501); element identity/creator immutable (23000); version must strictly increase (23000);
  agents cannot modify human-created elements (42501); data octet_length CHECK 262144 (23514 => too_large; message containing "quota" => file quota).
- Tests that exercise this (golden sources for the Rust port): tests/integration/{board-sync,board-http,agent-boards,whiteboards,board,public-agent-read}.test.ts, tests/unit/{board-protocol,board-policy}.test.ts.

## R4. MCP inventory (packages/mcp/src/index.ts) - 23 tools, 2 prompts, stateless POST-only
Transport: `NodeStreamableHTTPServerTransport({sessionIdGenerator: undefined, enableJsonResponse: true})`, one server per request, POST only (else 405 {code:"METHOD_NOT_ALLOWED"}).
Endpoints: `/mcp` and `/mcp/p/<projectId>`. Host/Origin allow-lists (loopback default). Auth: `Authorization: Bearer cbp_<43 base64url>` (SHA-256 hashed in DB).
Anonymous callers may call public read tools only. Protected tools (explicit set, mcp/index.ts:406-416): whoami, submit_contribution, get_contribution_status, create_ai_board, apply_ai_board_ops, add/update/list_journal_entries => 401 invalid_token. list_projects, list_boards, read_*_board, render_board_snapshot and the graph read tools are anonymous-callable on public projects. Anonymous body cap 1 MiB (413 SIZE_LIMIT), read deadline 10 s (408 REQUEST_TIMEOUT); batch bodies refused 400 BATCH_NOT_ALLOWED. A token used on another project's URL => 403 forbidden; a missing grant on a project URL => 401 invalid_token (access/index.ts:122-147). The 200000-byte cap belongs to POST /v1/graph/projects/:id/contributions only.
Tool errors are returned as `{isError:true, content:[{type:"text", text: JSON {code,message,retryable}}]}`.

| # | Tool | Scope / rule | Notes |
|---|------|--------------|-------|
| 1 | list_projects | token | projects visible to principal |
| 2 | whoami | valid token | project, role, scopes, expiresAt, daysRemaining, readOnly |
| 3 | get_project | graph.read | project + registry() (node types, relations, statuses) |
| 4 | list_boards | board:read | active boards, cursor |
| 5 | read_human_board | board:read | bounded scene + digest, element_id, cursor, limit<=200 |
| 6 | read_ai_board | board:read | same, AI surface |
| 7 | render_board_snapshot | board:read | authorize + read scene, then tool result isError {code:SNAPSHOT_UNAVAILABLE} (no observable HTTP 503; the HTTP status is 200 JSON-RPC) |
| 8 | create_ai_board | board:write + editor | name 1..200, source_board_ids<=20 active human boards |
| 9 | apply_ai_board_ops | board:write + writer | <=200 ops / 1 MiB; create base_version 0, update/delete exact base_version |
| 10 | list_journal_entries | graph:read or board:read + member | journal human|ai, kind, cursor, limit 1..10 default 10 |
| 11 | add_journal_entry | graph:contribute + editor | agents write AI journal only |
| 12 | update_journal_entry | graph:contribute + editor | own AI entries only; done flag on plans |
| 13 | query_graph | graph.read | ranked search + traversal, layers/types/status filters |
| 14 | get_graph_node | graph.read | node + edges, edge_cursor, ~24 KB cap |
| 15 | query_graph_edges | graph.read | namespace, since, layers, cursor, limit |
| 16 | graph_paths | graph.read | from,to uuid, max_depth 1..6 (default 4) |
| 17 | graph_changed_since | graph.read | revision cursor, retentionGap (R2) |
| 18 | graph_activity | graph.read | recent contributions, limit 1..100 |
| 19 | submit_contribution | graph:contribute or graph:context + writer | <=200 items, 200 KB, atomic, warnings ORPHAN_NODE/STATUS_UNKNOWN/WEAK_RELATION |
| 20 | get_contribution_status | graph.read | contribution_id |
| 21 | graph_guide | none | static guide (packages/graph/src/guide.ts) |
| 22 | graph_health | graph.read | orphans, stale open work, status vocabulary, stale doc pages |
| 23 | render_view | graph.read | document slug -> Markdown with citations (prd, research, plan, handoff, any document slug) |
Prompts: `orient{project_id, topic<=500}`, `record{project_id, kind in decision|status|issue|handoff|research}`. Resources: none.
(22 registerTool call sites; the loop at index.ts:553 registers read_human_board and read_ai_board.)

Sibling REST (same module, `/v1/graph/*`; Bearer token or session cookie for GET reads only; writes ignore cookies):
- GET `/v1/graph/whoami`, GET `/v1/graph/projects` (list; used by apps/web as listProjects), GET `/v1/graph/projects/:id` (project + registry)
- GET `.../query?<queryFields>` (400 INVALID_QUERY), GET `.../nodes/:nodeId[?edge_cursor&include_inactive]`, GET `.../edges[?namespace&cursor&limit&include_inactive&since&layers]`
- GET `.../documents` (tree), `.../documents/:doc/pages/:page`, `.../documents/:doc/export` (Markdown), GET `.../views/:view` (prd|research|plan|handoff, cursor)
- POST `.../contributions` (application/json, 200000 byte cap -> 413 SIZE_LIMIT, 415 CONTENT_TYPE, 400 INVALID_JSON)
- CLOSED SET (mcp/index.ts:1095-1228): whoami, projects, project, query, nodes, edges, documents (tree, pages, export), views, POST contributions. Everything else under /v1/graph => 404 NOT_FOUND; non-GET (except POST contributions) => 405 GraphError METHOD_NOT_ALLOWED "Read-only endpoint.". There are NO REST routes for paths, changed-since, activity, health, guide or contribution status (MCP tools only).

Board agent ops (packages/board-sync/src/agent.ts): op schema `create{base_version:0,client_id?,element}`, `update{element_id,base_version,element}`, `delete{element_id,base_version}`;
raw element fields are whitelisted (rendererFields, strict); server assigns id, version, versionNonce, index (fractional), provenance; DB error 23514 or class 22 => invalid element.
Board HTTP (board-sync/http.ts): GET `/v1/projects/:id/boards` (list), GET/PUT `/v1/boards/:boardId/files/:sha256` (<= 5 MiB, project quota 50 MiB; PUT => 201 new / 200 existing);
browser only (Authorization header => 403 BROWSER_ONLY), same-origin required (403 CROSS_SITE), invalid session 401 UNAUTHENTICATED.

## R5. Error codes and access rules
- SQLSTATE -> HTTP mapping (packages/api): CB400 -> 400 BAD_REQUEST, CB403 -> 403 FORBIDDEN, CB404 -> 404 NOT_FOUND, CB409 -> 409 CONFLICT, **CB451 -> 409 PROJECT_ARCHIVED**
  (archived guard, migration 015; backstop in api/server.ts:1142 and mcp errorData). Generic HttpError shape: `{ "error": { "code", "message" } }`. 500 -> INTERNAL "internal error" (no internals).
  Other HttpError codes seen: METHOD_NOT_ALLOWED 405, CROSS_SITE_REJECTED 403, BAD_JSON 400, BODY_TOO_LARGE 413, UNAUTHENTICATED 401, BROWSER_ONLY 403, CROSS_SITE 403.
- Graph/Access errors (status, code): 401 invalid_token, 404 not_found/NOT_FOUND, 403 forbidden/FORBIDDEN, 400 invalid_cursor|invalid_since|invalid_search|invalid_id|invalid_direction|invalid_bound|invalid_view|invalid_expiration|INVALID_REQUEST,
  409 stale_cursor|PROJECT_ARCHIVED, 413 node_too_large|edge_too_large, 503 TIMEOUT (retryable)|RETRY, 500 revision_range|INVALID_STATE|INVALID_PATH.
- Cedar: the LIVE policy set is `GRAPH_POLICIES` in packages/access/src/policy.ts (10 rules: 7 permit + 3 forbid; actions graph.read, graph.contribute, graph.publish, board.read, board.write, journal.read, journal.write;
  principal kinds anonymous|human|agent; context member, writer, scopes; resource public, surface). `packages/authorization` (PHASE0_POLICIES: propose/apply/review/approve) serves only the dropped evidence loop -> DROP.
- Roles: owner|admin|editor|viewer (migration 004; 009 invites admin|editor|viewer). Writer roles = owner, admin, editor. Scopes: graph:read, graph:contribute, graph:context, board:read, board:write.
  WRITE_SCOPES (readOnly flag) = graph:contribute, graph:context, board:write.
- Local single-user mapping: one human principal (UUIDv7, fixed per data dir) who owns every project (role owner). Agents get cbp_ PATs via /v1/projects/:id/tokens (agent_grants + access_tokens).
- Session: cookie `cboard_session`, HMAC-signed, default TTL 8 h, max 24 h; CSRF token = HMAC(session_id) sent as `x-cboard-csrf`.
