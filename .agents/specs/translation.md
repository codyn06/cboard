# PL/pgSQL and SQL to Rust + SQLite translation (ticket 1b)

Inputs: `packages/postgres/migrations/001-025`, the SQL call sites in `packages/{access,api,board-sync,graph}/src` (no SQL in `packages/mcp`), spec sections 3, 6, 8.2. Target DDL: `schema.sql` (checked by `tools/check-schema.js`).
Rust locations name the module ticket 2a-2c creates in `crates/cboard-storage/src/` (`projects.rs`, `tokens.rs`, `journal.rs`, `users.rs`, `access.rs`, `boards.rs`, `graph/*.rs`, `db.rs`, `error.rs`).

## 1. Conventions

### 1.1 Transactions replace locks and isolation levels
| Postgres | SQLite / Rust |
|---|---|
| `BEGIN ISOLATION LEVEL SERIALIZABLE` + 40001 retry (contributions.ts:119) | Writer connection, `BEGIN IMMEDIATE` (one writer at a time, no retry loop). |
| `BEGIN ... REPEATABLE READ READ ONLY` (reads.ts, read.ts:149, health.ts:60) | Reader-pool connection (`query_only=1`), `BEGIN` (deferred): a WAL read transaction is a stable snapshot. |
| `SET LOCAL statement_timeout='3000ms'` (read.ts:151, health.ts:61) | `Connection::progress_handler` that interrupts after 3000 ms; `SQLITE_INTERRUPT` maps to 503 `TIMEOUT` (retryable), as `GraphError(503,"TIMEOUT")`. |
| `pg_advisory_xact_lock(...)` (contributions.ts:189, node-visibility.ts:38, agent.ts:485, store.ts:316, 007/010/011 functions) | Dropped: `BEGIN IMMEDIATE` already serialises writers. |
| `SELECT ... FOR UPDATE` / `FOR SHARE` (journal.ts:205, agent.ts:286/523, store.ts:322, 013/019/022) | Dropped clause: the row is read inside the `BEGIN IMMEDIATE` write transaction. |
| `SAVEPOINT x` / `ROLLBACK TO` / `RELEASE` (agent.ts:676-693, store.ts:393-400) | Same SQL (`rusqlite::Savepoint`): one element failing a trigger rolls back only that element. |
| `now()` / `clock_timestamp()` | Bound parameter from the `Clock` seam (ISO-ms string). Same value for the whole transaction (Postgres `now()` semantics); `clock_timestamp()` in `activeToken` (access/index.ts:105) also uses the request clock. |
| `make_interval(days => $n)` | Rust computes `expires_at = now + days` and binds it. |
| `$1::uuid`, `::text`, `::int`, `::bigint`, `::timestamptz` casts | Dropped; Rust binds typed values (`Uuid` as lowercase text, `i64`, ISO-ms text). `revision::text` (bigint returned as string by pg) becomes `i64`; JSON output keeps the Node field types (fixtures decide). |
| `x = ANY($n::type[])` | `x IN (SELECT value FROM json_each(?n))` with the list bound as a JSON array (or `rarray()` from rusqlite `array` feature; json_each keeps the stock CLI able to replay queries). |
| `unnest($1, $2) WITH ORDINALITY a(x, y, ord)` | `json_each(?1) a JOIN json_each(?2) b ON b.key = a.key`; ordinal = `a.key + 1` (json_each.key is 0-based, ORDINALITY 1-based, spec 8.2 item 15). |
| `CROSS JOIN LATERAL (... LIMIT k)` | `row_number() OVER (PARTITION BY ... ORDER BY ...) <= k` in a subquery. |
| `(array_agg(x ORDER BY y))[1:k]` | `json_group_array(x)` over `(SELECT ... ORDER BY y LIMIT k)`; or `json_group_array(x ORDER BY y)` (SQLite >= 3.44) filtered by `row_number() <= k`. |
| `jsonb_agg(x ORDER BY y)` / `COALESCE(..., '[]'::jsonb)` | `json_group_array(json(x) ORDER BY y)` (SQLite >= 3.44); `coalesce(..., '[]')`. |
| `j->>'k'` | `j ->> '$.k'` (SQLite >= 3.38 `->>`; same result type rules for text). |
| `jsonb ? key`, `(j -> k) ? s` (health.ts:99 vocabulary test) | `json_type(?7, '$.' || k) IS NOT NULL` and `EXISTS (SELECT 1 FROM json_each(?7, '$.' || k) WHERE value = s)`; better: Rust passes the vocabulary as two JSON arrays and the test is done in Rust after the query (health is a small result). |
| `(a, b) < (c, d)` row-value comparison | Same syntax (SQLite >= 3.15). |
| `COLLATE "C"` | Dropped: SQLite BINARY collation is byte order. |
| `NULLS FIRST` | Same (SQLite >= 3.30); also the SQLite default for ASC. |
| `ON CONFLICT (...) DO NOTHING / DO UPDATE SET c = EXCLUDED.c` | Same syntax (`excluded.c`). Caveat: BEFORE INSERT triggers still fire for the conflicting row (see 4.4). |
| `RETURNING` | Same (SQLite >= 3.35). |
| `WITH x AS MATERIALIZED (...)` | Same (SQLite >= 3.35). |
| `WITH RECURSIVE ... UNION` (read.ts traversal) | Same; SQLite requires the recursive CTE to be named in `WITH RECURSIVE` at the start of the statement (the Node code rewrites `WITH ` -> `WITH RECURSIVE `; Rust always emits `WITH RECURSIVE`). |
| `count(*) OVER (PARTITION BY ...)`, `row_number()` | Same (SQLite >= 3.25). |
| `bool_or(x)` | `max(x)` over 0/1. |
| `array_position(ARRAY['owner','admin','editor','viewer'], role)` | `CASE role WHEN 'owner' THEN 1 WHEN 'admin' THEN 2 WHEN 'editor' THEN 3 ELSE 4 END`. |
| `regexp_matches(body, '\[\[cite:(uuid)\]\]', 'g')` (visibility.rs citations) | Rust: `parseCitations` equivalent extracts cited ids from the page body before the query; the ids are bound as a JSON array. No REGEXP in SQL. |
| `similarity(a,b)`, `a % b` (pg_trgm), `normalize(x, NFKC)`, `lower(regexp_replace(trim(...),'\s+',' ','g'))` | Rust scalar functions `similarity(a,b)` (search.md section 5) and `norm_title(x)` (search.md 5.4), registered with `FunctionFlags::SQLITE_DETERMINISTIC` on every connection; `a % b` = `similarity(a,b) >= 0.3`. |
| `search @@ websearch_to_tsquery('english', $q)`, `ts_rank` | FTS5 `graph_nodes_fts MATCH ?` with a query string built in Rust; `bm25()` (search.md sections 3-4). |
| `strpos(lower(t), lower(q)) > 0` | `instr(lower(t), lower(?)) > 0` (both ASCII-only lowercasing, as Postgres in the C locale used by the tests), accelerated by `graph_nodes_tri` (search.md 4.3). |
| `octet_length(x)` | `octet_length(x)` (SQLite >= 3.43). |
| `char_length(x)` / `length(x)` | `length(x)` counts code points, as Postgres. Rust validation counts UTF-16 units first, as Node (`journal.ts:59` "never looser than the database"), so the DB check never fires on API input. |
| `encode(sha256(data),'hex')` | Rust `sha2`; the CHECK is only format (`schema.sql` whiteboard_files). |
| `gen_random_uuid()` | Rust `Uuid::now_v7()` (IdGen seam). |

### 1.2 Error prefixes (storage `DbError`)
A `rusqlite::Error::SqliteFailure` whose message contains `CB<nnn>:` is parsed into `DbError::Coded { code, message }`; the text after the colon is the Postgres message, unchanged.

| Prefix | Postgres origin | HTTP / tool | WebSocket |
|---|---|---|---|
| `CB400` | SQLSTATE CB400; 23514 data size CHECK | 400 `BAD_REQUEST` (projects/tokens/journal map their own codes as Node does) | element rejected `invalid` (`too_large` for `CB400:too_large`) |
| `CB403` | CB403; 42501 board guards | 403 `FORBIDDEN` / board HTTP `READ_ONLY` | rejected `read_only` |
| `CB404` | CB404 (022) | 404 `NOT_FOUND` | - |
| `CB409` | CB409; 23000 element/board/journal identity guards | 409 `CONFLICT` | rejected `stale` (version must increase) |
| `CB413` | 23514 with "quota" (whiteboard_file_guard) | 413 `QUOTA_EXCEEDED` | - |
| `CB451` | CB451 `PROJECT_ARCHIVED` (015) | 409 `PROJECT_ARCHIVED` | rejected `read_only` after a `perm` push (as Node) |
| `CB500` | 23000 from `deny_mutation` / `graph_head_advance` / sequence guards | 500 `INTERNAL` "internal error" (log the message) | close 1011 |
| `CHECK constraint failed: <name>` without prefix | 23514 | 400 `BAD_REQUEST` on input paths (Rust validates first, so this is a bug signal) | `invalid` |
| `FOREIGN KEY constraint failed` | 23503 | 500 `INTERNAL` (all FK targets are checked by Rust first) | `invalid` |
| `SQLITE_BUSY` | 40001/40P01 | 503 `RETRY` (retryable); should not happen with one writer | - |

## 2. Migrations 001-025: drop or keep

| # | Migration | Decision | What the port keeps |
|---|---|---|---|
| 001 | init (evidence loop, legacy boards, commits/operations/outbox, deny_mutation, heads_advance_by_one, sequence_advance_by_one) | DROP tables | Only the append-only pattern (`deny_mutation` final form from 017) as `*_immutable` / `*_no_delete` triggers. |
| 002 | review_status_guard | DROP | - |
| 003 | source_identities, ingestion_requests, cboard_encode_url_part, cboard_normalize_identity, data backfill | DROP | - |
| 004 | projects, project_members | KEEP | Tables as is (TEXT ids). |
| 005 | agent_clients, agent_grants, access_tokens | KEEP | Tables; scopes CHECK -> trigger `agent_grants_scopes`; hash regex -> GLOB CHECK. |
| 006 | typed graph | KEEP | All tables, seed rows, indexes except the two GIN indexes (replaced by FTS5); `search` tsvector column replaced by `graph_nodes_fts`/`graph_nodes_tri`; `graph_head_advance`; immutability triggers. Adds `graph_nodes.row_id`. |
| 007 | whiteboards | KEEP | Tables; guards as triggers (verify-only, section 4); `project_default_boards` -> Rust; `whiteboard_seq_init` and the element log stay triggers; backfill INSERT dropped (empty database). |
| 008 | board agent scopes | KEEP | Folded into `agent_grants_scopes` (five scopes). |
| 009 | users, auth_identities, project_invitations, sign-in/invite/remove functions | KEEP `users`, `auth_identities`; `cboard_member_role` -> Rust. DROP `project_invitations`, `cboard_sign_in`, `cboard_invite`, `cboard_revoke_invitation`, `cboard_remove_member` (single user, routes not mounted, spec 8.1 item 5). |
| 010 | token management | KEEP | `access_tokens.created_at`, index; `cboard_issue_token`, `cboard_revoke_token` -> `tokens.rs`. |
| 011 | project create | KEEP | `cboard_create_project` -> `projects::create`. |
| 012 | device grants | DROP | - (device routes not mounted). |
| 013 | project lifecycle | KEEP | `archived_at`, `archived_visibility`, pair CHECK, `project_lifecycle_events`; archive/restore/delete -> Rust; `deny_mutation` bypass -> `project_delete_guard`. |
| 014 | document pages | KEEP | `document_page` type row, 32768-byte body CHECK. |
| 015 | archived guard | KEEP | `cboard_assert_project_writable` -> Rust check + `*_archived_guard*` triggers (minus `project_invitations`). |
| 016 | candidate-read indexes | KEEP | Three indexes. |
| 017 | code history compaction | KEEP `graph_code_retention` (empty) only; DROP `graph_code_compactions`, `cboard_compact_code_history`; `deny_mutation` final definition is the one ported (spec 8.2 item 17). |
| 018 | compaction hardening | DROP | - |
| 019 | member role change | DROP | `cboard_set_member_role` (single user; route not mounted). |
| 020 | journal | KEEP | Table, index, `journal_tags_valid` -> trigger, `journal_entry_guard` -> trigger (verify-only) + Rust `updated_at`; delete order (+ journal first). |
| 021 | node public | KEEP | Table (backfill INSERT dropped: empty database) + archived guard. |
| 022 | project settings | KEEP | `old_value`/`new_value`, `rename`/`visibility` actions; `cboard_settings_project`, `cboard_rename_project`, `cboard_set_project_visibility`, `cboard_set_display_name` -> Rust. |
| 023 | MCP OAuth | DROP | `oauth_resource_config`, `oauth_grants`, hook and grant functions. Consequence: tokens.ts:51 `NOT EXISTS (... oauth_grants ...)` filter is dropped (no OAuth grants exist locally). |
| 024 | OAuth board scopes | DROP | - |
| 025 | OAuth grant per project | DROP | - |

## 3. Functions (every SECURITY DEFINER function plus the plain trigger functions)

Kept functions become Rust functions running inside one `BEGIN IMMEDIATE` transaction on the writer connection; they raise `DbError::Coded` with the same code and message as the PL/pgSQL `RAISE`. Every "role" lookup is `cboard_member_role` (3.1).

### 3.1 Access helpers
| Postgres | Rust | Notes |
|---|---|---|
| `cboard_member_role(project, user)` (009) | `access::member_role(conn, project, user) -> Option<Role>`: `SELECT role FROM project_members WHERE project_id=? AND user_id=? AND removed_at IS NULL` | Used by tokens, lifecycle, settings, journal, boards. |
| `cboard_assert_project_writable(project)` (015) | `access::assert_writable(conn, project)`: `SELECT 1 FROM projects WHERE id=? AND archived_at IS NOT NULL` -> `CB451:PROJECT_ARCHIVED` | Called before writes for a clean error; the triggers are the backstop. |

### 3.2 Projects (011, 007, 013, 022)
`projects::create(actor, title, visibility) -> Project` (`cboard_create_project` + `project_default_boards` + `whiteboard_seq_init`):
1. `SELECT 1 FROM users WHERE id=?actor` else `CB403:unknown user`.
2. `title.trim()` (Postgres `btrim` trims spaces only: trim `' '` only, not all whitespace, to keep parity), length 1..200 code points else `CB400:title must be 1 to 200 characters`.
3. visibility in {private, public} else `CB400:visibility must be private or public` (API default `private`).
4. `SELECT count(*) FROM projects WHERE owner_id=?actor` >= 50 => `CB409:too many projects` (API maps to 409 "you can own at most 50 projects" as Node).
5. `INSERT INTO projects(id,title,visibility,owner_id)` with a new UUIDv7; `INSERT INTO project_members(project_id,user_id,role) VALUES(?,?,'owner')`.
6. `INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind)` twice: (`human`, `Human board`) then (`ai`, `AI board`), `created_by = actor`, `created_by_kind = 'system'`, new UUIDv7 ids. Trigger `whiteboards_seq_init` creates both `whiteboard_seq` rows (seq 0).
No `graph_sequences` row: it is created by the first contribution or publish mark (as Node).

`projects::lifecycle_project(actor, project)` (`cboard_lifecycle_project`): role must be `owner` (else, and when the project is missing, `CB403:only the project owner may do this`; one error, no existence oracle); returns the row.
- `archive`: `archived_at IS NOT NULL` => `CB409:project is already archived`; `UPDATE projects SET archived_at=?now, archived_visibility=visibility, visibility='private'`; event `archive` (project_name = title).
- `restore`: `archived_at IS NULL` => `CB409:project is not archived`; `UPDATE projects SET visibility=archived_visibility, archived_at=NULL, archived_visibility=NULL`; event `restore`.
- `delete(actor, project, confirm_name)`: not archived => `CB409:archive the project before deleting it`; `confirm_name != title` (exact, no trim) => `CB400:confirmation name does not match`; then the delete sequence in 3.4.

`projects::settings_project(actor, project, owner_only)` (`cboard_settings_project`): no role or no project => `CB404:not found`; role not owner/admin, or owner_only and not owner => `CB403:not allowed for your role`; archived => `CB409:project is archived` (spec 8.1 item 8: 409 `CONFLICT`, not PROJECT_ARCHIVED).
- `rename(actor, project, title)`: settings_project(owner_only=false); trimmed 1..200 else `CB400:title must be 1 to 200 characters`; if changed: UPDATE + event `rename` (project_name = new title, old_value, new_value). Returns the stored title.
- `set_visibility(actor, project, visibility)`: settings_project(owner_only=true); value check `CB400:visibility must be private or public`; if changed: UPDATE + event `visibility` (project_name = title, old/new visibility). Returns the value. The publish gate (graph_node_public) is untouched.

Order note: Postgres evaluates `v_title`/role checks in DECLARE order: rename checks the role (settings_project) before the title; keep that order so error precedence matches fixtures (`projects/rename-as-viewer.json` 403 before 400).

### 3.3 Users (022)
`users::set_display_name(actor, name)` (`cboard_set_display_name`): trimmed 1..200 else `CB400:display name must be 1 to 200 characters`; `UPDATE users SET display_name=? WHERE id=?`; no row => `CB403:unknown user`. Returns the name.
`users::ensure_local_user()` (new, ticket 4c): first run inserts the single user (UUIDv7, email NULL, display_name `You`).

### 3.4 Delete project (013 + 020, spec 8.1 item 8)
Inside the delete transaction, in this order (matches the tested sequence in `check-schema.js`):
1. `INSERT INTO project_delete_guard(project_id) VALUES(?)` (replaces `set_config('cboard.project_delete', ...)`; the append-only triggers let DELETE through only for this project).
2. `journal_entries`; `whiteboard_element_log`, `whiteboard_files`, `whiteboard_elements`, `whiteboard_seq` (all `WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id=?)`); `whiteboards`.
3. `graph_node_provenance`, `graph_edge_provenance`, `graph_identities` (non-deferred FKs first), `graph_edges`, `graph_nodes` (FTS delete triggers fire), `graph_edge_heads`, `graph_node_heads`, `graph_contributions`, `graph_sequences`. `graph_node_public` and `graph_code_retention` go by `ON DELETE CASCADE`.
4. `access_tokens WHERE grant_id IN (SELECT id FROM agent_grants WHERE project_id=?)`; remember `SELECT DISTINCT client_id FROM agent_grants WHERE project_id=?`; `agent_grants`; `agent_clients` among those ids with no remaining grant.
5. `project_members`, `projects`; dropped from the Postgres list: `device_grants`, `project_invitations`.
6. `INSERT INTO project_lifecycle_events(...,'delete',...)`; `DELETE FROM project_delete_guard WHERE project_id=?`; COMMIT (deferred FKs are checked here).

### 3.5 Tokens (010; 005 issueAccessToken)
`tokens::issue(actor, project, label, scopes, days) -> IssuedToken` (`cboard_issue_token`):
1. role = member_role else `CB403:not a member`.
2. label `trim` 1..100 else `CB400:label must be 1 to 100 characters`.
3. scopes non-empty, subset of the five, no duplicates else `CB400:invalid scopes` (trigger `agent_grants_scopes` is the backstop).
4. role not in owner/admin/editor and any of graph:contribute, graph:context, board:write => `CB403:viewers can only have read scopes`.
5. days 1..90 else `CB400:token lifetime must be 1 to 90 days` (spec 8.1 item 6).
6. Active tokens of (project, actor): `SELECT count(*) FROM access_tokens t JOIN agent_grants g ON g.id=t.grant_id WHERE g.project_id=? AND g.user_id=? AND t.revoked_at IS NULL AND g.revoked_at IS NULL AND t.expires_at > ?now` >= 25 => `CB409:too many active tokens`.
7. Secret `cbp_` + base64url(32 random bytes) (43 chars), `token_hash = hex(sha256(secret))`; inserts `agent_clients(id,user_id,label)`, `agent_grants(id,client_id,project_id,user_id,scopes)`, `access_tokens(id,grant_id,token_hash,expires_at=now+days)`. The secret is returned once and never stored.

`tokens::revoke(actor, project, token) -> bool` (`cboard_revoke_token`): `UPDATE access_tokens SET revoked_at=?now WHERE id=? AND revoked_at IS NULL AND expires_at > ?now AND grant_id IN (SELECT id FROM agent_grants WHERE project_id=? AND user_id=?)`; returns `changes() > 0`. Not archive-guarded (015 guards INSERT only).

### 3.6 Journal (020)
`journal_tags_valid` -> CHECK (array, <= 10) + triggers `journal_entries_tags_insert` / `journal_entries_guard_update` (items 1..40 chars) => `CB400:invalid journal tags`; Rust validates first (`tagList`).
`journal_entry_guard` -> trigger `journal_entries_guard_update` (identity/side/author/kind/created_at immutable => `CB409:journal entry identity, side, author and kind are immutable`; archived entry frozen => `CB409:an archived journal entry cannot change`) + Rust sets `updated_at = ?now` on INSERT and every UPDATE (the trigger cannot assign NEW).
API rules ported to `journal.rs` (journal.ts): people write the human journal, agents the AI journal (`who`); list/create/update/delete/done authorise through the policy (`journal.read`/`journal.write` on the entry's side); only the entry's own author may change it (`403 forbidden`); outsiders and unknown ids `404 not_found`; delete = `archived_at = now` (soft); done only for plans (`DONE_ONLY_FOR_PLANS`); keyset `(created_at,id) < (cursor row)`; limits title 200, body 20000, 10 tags x 40 (UTF-16 units in Rust validation).

### 3.7 Whiteboards and elements (007, 015): board guard mapping (spec 8.2 item 19)
| Postgres rule (function, SQLSTATE) | SQLite trigger / CHECK | Message | Rust/WS/HTTP outcome |
|---|---|---|---|
| `whiteboard_guard` UPDATE identity/surface/creator (23000) | `whiteboards_guard_update` | `CB409:whiteboard identity and surface are immutable` | bug: 500 |
| `whiteboard_guard` agent inserts human board (42501) | `whiteboards_guard_insert` | `CB403:an agent cannot create a human board` | `create_ai_board` never asks for it; 403 |
| `whiteboard_guard` source_board_ids not human boards of the project (23000) | `whiteboards_guard_insert/_update` (json_each) | `CB400:invalid source board: ...` | create_ai_board validates first: tool error `INVALID_REQUEST` (as agent.ts) |
| `whiteboard_seq_init` (AFTER INSERT) | `whiteboards_seq_init` | - | seq row at 0 |
| `whiteboard_keep_human` (deferred constraint trigger) | `whiteboards_keep_human` (immediate, per row) | `CB409:a project must keep at least one non-archived human board` | 409 |
| `project_default_boards` (AFTER INSERT ON projects) | Rust `projects::create` step 6 | - | - |
| element INSERT sets `last_editor = author` | Rust sets; `whiteboard_elements_guard_insert` verifies | `CB500:element last editor must equal the author on insert` | bug: 500 |
| element identity/creator immutable (23000) | `whiteboard_elements_guard_update` | `CB409:element identity and creator are immutable` | ws reject `invalid` (store never changes them) |
| agent edits human board (42501) | `whiteboard_elements_guard_insert/_update` | `CB403:agents cannot write human boards` | ws n/a (agents have no socket); MCP `apply_ai_board_ops` tool error `FORBIDDEN`; board HTTP 403 `READ_ONLY` |
| version must increase (23000) | `whiteboard_elements_guard_update` | `CB409:element version must increase` | ws reject `stale` (current element returned) |
| agent modifies human-created element (42501) | `whiteboard_elements_guard_update` | `CB403:agents cannot modify a human-created element` | MCP op rejected, human element untouched |
| `last_human_edit_at := now()` on human writes, kept on agent writes | Rust sets the column (`?now` for human editor, unchanged for agent update, NULL for agent insert) | - | - |
| `UPDATE whiteboard_seq SET seq = seq + 1 RETURNING seq INTO NEW.seq` | Rust: `UPDATE whiteboard_seq SET seq=seq+1 WHERE board_id=? RETURNING seq`, then writes the element with that seq; `whiteboard_seq_advance` + element guard verify | `CB500:element seq must be the advanced board seq` / `CB500:board sequence may only advance by one` | bug: 500 |
| `octet_length(data::text) <= 262144` (23514) | `CONSTRAINT "CB400:too_large" CHECK (octet_length(data) <= 262144)` | `CHECK constraint failed: CB400:too_large` | ws reject `too_large` (frame-level 4413 happens first for oversized frames, 1a finding); MCP `invalid` |
| `whiteboard_element_log_write` (AFTER INSERT/UPDATE) | `whiteboard_elements_log_insert/_update` | - | - |
| `whiteboard_file_guard` agent file on human board (42501) | `whiteboard_files_guard` | `CB403:agents cannot write human boards` | HTTP 403 `READ_ONLY` |
| `whiteboard_file_guard` quota > 52428800 (23514 "quota") | `whiteboard_files_guard` | `CB413:project upload quota exceeded (50 MB)` | HTTP 413 `QUOTA_EXCEEDED` |
| sha256 regex, `sha256 = encode(sha256(data))`, `octet_length(data) = byte_size` | GLOB CHECK; Rust hashes; `length(data) = byte_size` | CHECK failed | HTTP 400 `HASH_MISMATCH` / `BAD_HASH` checked before the insert (board-sync/http.ts:166-190) |
| `cboard_archived_guard_board` on elements (INSERT/UPDATE) and files (INSERT) | `whiteboard_elements_archived_guard_*`, `whiteboard_files_archived_guard` | `CB451:PROJECT_ARCHIVED` | ws `read_only` (mode degrades to read on archive), HTTP 409 `PROJECT_ARCHIVED` |
| `deny_mutation` on files and log | `whiteboard_files_*`, `whiteboard_element_log_*` | `CB500:...append-only` | bug: 500 |

### 3.8 Graph (006, 014, 016, 021) and the archived guard (015)
| Postgres | SQLite / Rust |
|---|---|
| `deny_mutation` on graph_nodes, graph_edges, graph_contributions, graph_node_provenance, graph_edge_provenance, graph_identities (BEFORE UPDATE OR DELETE, TRUNCATE) | `<table>_immutable` (UPDATE) and `<table>_no_delete` (DELETE unless `project_delete_guard`); TRUNCATE does not exist in SQLite. |
| `graph_head_advance` + `no_delete` on graph_node_heads / graph_edge_heads | `graph_*_heads_advance`, `graph_*_heads_no_delete`. Rust: `UPDATE graph_node_heads SET revision=revision+1 WHERE project_id=? AND id=? AND revision=?` and checks `changes()==1` (else conflict, as Node). |
| graph_sequences (no trigger in Postgres) | `graph_sequences_advance` (+1 only). Rust upsert `INSERT ... ON CONFLICT(project_id) DO UPDATE SET revision=excluded.revision` with `next = head + 1`. |
| GIN `to_tsvector` / `gin_trgm_ops` indexes | `graph_nodes_fts`, `graph_nodes_tri` + `graph_nodes_fts_insert/_delete` triggers (search.md). |
| `cboard_archived_guard_project` on graph_contributions, graph_node_public, agent_grants, whiteboards, journal_entries; `_token` on access_tokens; `_board` on elements/files | `*_archived_guard*` triggers, same tables and events (INSERT; plus UPDATE for whiteboards, whiteboard_elements, journal_entries); `project_invitations` dropped. |
| 021 backfill of graph_node_public | Dropped (empty database). Rust `node_visibility::set(project, node, public)`: hand-written check (`layer <> 'project_context'` and no repo provenance), `next = head + 1`, INSERT ... ON CONFLICT DO NOTHING or DELETE, then the sequence upsert only when a row changed (node-visibility.ts:31-76). |
| 014 document pages | Type row + body CHECK. Document reads stay in Rust (`documents.rs`), citations parsed in Rust (1.1). |

### 3.9 Dropped functions (no port)
`review_status_guard` (002); `cboard_encode_url_part`, `cboard_normalize_identity`, `ingestion_requests_guard` (003); `heads_advance_by_one`, `sequence_advance_by_one` (001, workspace tables); `cboard_sign_in`, `cboard_invite`, `cboard_revoke_invitation`, `cboard_remove_member` (009); `cboard_device_start`, `cboard_device_poll`, `cboard_device_approve`, `cboard_device_deny` (012); `cboard_compact_code_history` (017, 018); `cboard_set_member_role` (019); `cboard_oauth_access_token_hook`, `cboard_oauth_resource`, `cboard_oauth_grant_create` (023/024/025), `cboard_oauth_grant_revoke` (023).
Count check: `grep -v '^\s*--' *.sql | grep -c 'SECURITY DEFINER'` = 36 function definitions across 001-025 (including CREATE OR REPLACE re-definitions in 018/020/024/025); the spec's "43" also counted 7 comment lines that mention the phrase. Kept and ported (by name) = `cboard_member_role`, `cboard_issue_token`, `cboard_revoke_token`, `cboard_create_project`, `cboard_lifecycle_project`, `cboard_archive_project`, `cboard_restore_project`, `cboard_delete_project` (020 form), `cboard_assert_project_writable`, `cboard_settings_project`, `cboard_rename_project`, `cboard_set_project_visibility`, `cboard_set_display_name`, `whiteboard_seq_init`, `project_default_boards`, `whiteboard_element_guard`, `whiteboard_element_log_write`, `whiteboard_file_guard` (18); plain trigger functions ported: `deny_mutation` (017 form), `graph_head_advance`, `whiteboard_guard`, `whiteboard_keep_human`, `journal_tags_valid`, `journal_entry_guard`, `cboard_archived_guard_project/_board/_token`.

## 4. CHECK, json and array inventory (kept tables only; spec 8.2 items 15-16)

### 4.1 Regex CHECKs
The "37" count included dropped tables. Regex (`~`) CHECKs on kept tables are exactly three; all others are in dropped tables or functions (003 identity normalisation, 012 device codes, 017/018 code namespace, 023 OAuth resource/client id).
| Table.column (migration) | Postgres | SQLite DDL | Rust validation |
|---|---|---|---|
| `access_tokens.token_hash` (005:16; also 010:41 in the function) | `~ '^[0-9a-f]{64}$'` | `length(token_hash)=64 AND token_hash NOT GLOB '*[^0-9a-f]*'` | hash produced by Rust (always valid). |
| `whiteboard_files.sha256` (007:42) | `~ '^[0-9a-f]{64}$'` | `length(sha256)=64 AND sha256 NOT GLOB '*[^0-9a-f]*'` | path segment checked (`BAD_HASH` 400), then computed hash compared (`HASH_MISMATCH`). |
| `users.email` (009:8) | `email = lower(email) AND email ~ '^[^@\s]+@[^@\s]+$'`, NOT NULL | nullable; `email = lower(email) AND email GLOB '?*@?*' AND email NOT GLOB '*[ \t\n\r]*'` | `users::validate_email` (regex `^[^@\s]+@[^@\s]+$`) for future use; local user has NULL. |
GLOB is a core SQLite operator (not REGEXP, not an application function), so the stock CLI evaluates it; the GLOB forms are approximations used only as a backstop (`?*@?*` accepts a second `@`, which Rust refuses).

### 4.2 Other CHECKs moved to triggers (no subqueries in CHECK)
`agent_grants.scopes <@ ARRAY[...]` (005/008) -> `agent_grants_scopes`; `journal_tags_valid(tags)` items (020) -> journal tag triggers; `whiteboards.source_board_ids` membership (007 guard) -> whiteboards guards.

### 4.3 json / jsonb columns (JSON text + `json_valid`)
`graph_contributions.receipt` (object), `graph_nodes.properties` (object), `graph_edges.properties` (object), `graph_node_provenance.locator`, `graph_edge_provenance.locator` (object), `whiteboard_elements.data`, `whiteboard_elements.derived_from`, `whiteboard_element_log.data` (no CHECK: copied from a checked row).

### 4.4 Arrays (JSON arrays)
`agent_grants.scopes`, `graph_nodes.aliases`, `whiteboards.source_board_ids`, `journal_entries.tags`. Reads return them as JSON arrays (`json(col)` or parse in Rust); Node returned pg arrays as JS arrays, so the wire shape is unchanged.

### 4.5 json/array operators in kept SQL (call sites in section 5)
- `p.locator->>'kind'='repo'` (visibility.ts handWritten, read.ts:606, health.ts:99) -> `p.locator ->> '$.kind' = 'repo'`.
- `n.properties->>'document'` (contributions.ts:975), `g.properties->>'contextNamespace'` (read.ts:778, 017) -> `->> '$.document'`, `->> '$.contextNamespace'`.
- `c.receipt->>'status'` (read.ts:679) -> `c.receipt ->> '$.status'`.
- `unnest(n.aliases)` (contributions.ts:384) -> `json_each(n.aliases)`.
- `=ANY($n::uuid[]/text[])` (contributions.ts 261/561/567/902/916/975/983, store.ts 208/322, agent.ts 447, read.ts 212/376/524/533/679/788, documents-read.ts 148/155, health.ts 99) -> `IN (SELECT value FROM json_each(?n))`.
- `unnest($1::text[],$2::text[]) WITH ORDINALITY` (contributions.ts:72) -> section 5 S36.
- `jsonb_agg(p.locator ORDER BY p.ordinal)` (visibility.ts provenance) -> `json_group_array(json(p.locator) ORDER BY p.ordinal)`.
- `(array_agg(id ORDER BY id))[1:25]`, `bool_or`, `'{}'::uuid[]` (read.ts:679 activity) -> section 5 S58.
- `$7::jsonb ? k.type` / `($7::jsonb -> k.type) ? k.status` (health.ts:99) -> Rust-side vocabulary test (1.1).
- `ARRAY(SELECT ...)`, `unnest(ARRAY[from_id,to_id])` (read.ts edgeCandidates, activity) -> `SELECT from_id FROM x UNION SELECT to_id FROM x`.

## 5. SQL call-site catalogue (kept code)

153 `.query()` call sites exist in the scanned files; transaction control (BEGIN/COMMIT/ROLLBACK/SAVEPOINT/SET LOCAL, 33 sites) is covered by 1.1, and 12 sites belong to dropped features (sign-in, invitations, member role/removal, OAuth, legacy workspace reads), leaving 108 kept call sites. The remaining sites are listed once per distinct statement. "Rust" names the function in `cboard-storage`.

### access (packages/access/src/index.ts) -> `access.rs`
| # | Site | Statement (Postgres) | SQLite form / note |
|---|---|---|---|
| S01 | :74 | INSERT access_tokens (issueAccessToken) | Same; used only by tests/dev tools; `tokens::issue` is the product path. |
| S02 | :117 | `activeToken + AND t.token_hash=$1` (bearer lookup) | Same joins; `t.expires_at > ?now`; returns `scopes` as JSON array. `authenticate_bearer(hash)`. |
| S03 | :139 | OAuth grant lookup | DROP (023). |
| S04 | :183 | `activeToken + AND t.id,g.id,c.id,g.user_id` (re-check per request) | Same. |
| S05 | :200 | project + caller role (`SELECT p.*, m.role ... LEFT JOIN project_members`) | Same. `project_access(project, principal)`. |
| S06 | :262 | whoami: active token + project title | Same; `daysRemaining`, `readOnly` computed in Rust. |
| S07 | :289 | `SELECT project_id FROM agent_grants WHERE id=$1` | Same. |
| S08 | :293 | `SELECT id FROM projects ORDER BY id` (list for human/anonymous) | Same; visibility filtering in Rust as Node. |

### api: projects, settings, account, tokens, members, journal, node visibility
| # | Site | Statement | SQLite form / note |
|---|---|---|---|
| S09 | accounts.ts:55 | `SELECT email, display_name FROM users WHERE id=$1` | Same (`users::get`). |
| S10 | accounts.ts:63, tokens.ts:45 | `cboard_member_role` | `access::member_role` (3.1). |
| S11 | accounts.ts:76 | members list ordered by `array_position(...)`, email | `CASE` order (1.1); local mode returns the owner only (spec 8.1 item 5) but the query is kept for parity. |
| S12 | accounts.ts:47/87/105/116/132/145/157 | sign-in, invitations, invite, revoke invitation, set role, remove member | DROP (009/019, routes not mounted). |
| S13 | projects.ts:51 | `cboard_create_project` | `projects::create` (3.2). |
| S14 | projects.ts:60 | `SELECT id, title, visibility FROM projects WHERE id=$1` | Same (returned by `create`). |
| S15 | projects.ts:71/75/79 (lifecycle) | archive / restore / delete | `projects::{archive,restore,delete}` (3.2, 3.4). |
| S16 | projects.ts:84/94/104 (setting) | rename / visibility / display name | `projects::{rename,set_visibility}`, `users::set_display_name`. |
| S17 | tokens.ts:51 | token list with status CASE, `LIMIT 100`, OAuth exclusion | Same minus `NOT EXISTS (oauth_grants)`; `now()` -> `?now`; `COALESCE(t.revoked_at, g.revoked_at)`. |
| S18 | tokens.ts:75 | `cboard_issue_token(..., make_interval(days => $5), ...)` | `tokens::issue` (3.5). |
| S19 | tokens.ts:82 | issued token summary | Same. |
| S20 | tokens.ts:94 | `cboard_revoke_token` | `tokens::revoke`. |
| S21 | journal.ts:137 | cursor existence `SELECT 1 FROM journal_entries WHERE id=$1 AND project_id=$2` | Same. |
| S22 | journal.ts:159 | list: dynamic WHERE (journal, kind, `created_at >= since`, keyset `(created_at,id) < (SELECT ...)`), `ORDER BY created_at DESC, id DESC LIMIT n+1` | Same; `since` bound as ISO-ms text (string comparison is chronological for the fixed format). |
| S23 | journal.ts:186 | INSERT ... RETURNING | Same + `created_at`, `updated_at` = `?now`; tags as JSON. |
| S24 | journal.ts:205 | own entry `... AND archived_at IS NULL FOR UPDATE` | Drop `FOR UPDATE`. |
| S25 | journal.ts:247 | dynamic UPDATE (title, body_md, tags, done_at) RETURNING | Same + `updated_at = ?now`. |
| S26 | journal.ts:268 | `UPDATE ... SET done_at=$2` RETURNING | Same + `updated_at`. |
| S27 | journal.ts:280 | `UPDATE ... SET archived_at = now()` | `archived_at = ?now, updated_at = ?now`. |
| S28 | node-visibility.ts:38 | advisory lock | Drop. |
| S29 | node-visibility.ts:41 | hand-written test (`handWrittenSql`) on the head | Same with `->> '$.kind'`. |
| S30 | node-visibility.ts:53, contributions.ts:206, health.ts:63, read.ts:157 | `SELECT revision FROM graph_sequences WHERE project_id=$1` | Same (`i64`, 0 when absent). |
| S31 | node-visibility.ts:60, contributions.ts:706 | INSERT graph_node_public ... ON CONFLICT DO NOTHING | Same; `changes()` replaces `rowCount`. |
| S32 | node-visibility.ts:64, contributions.ts:711 | DELETE graph_node_public | Same. |
| S33 | node-visibility.ts:69, contributions.ts:763 | sequence upsert | Same (`excluded.revision`); guarded by `graph_sequences_advance`. |
| S34 | reads.ts:106/134/182, server.ts:521 | legacy workspace reads, stroke chunks, workspace_members | DROP (001 tables). |

### graph: contributions (packages/graph/src/contributions.ts) -> `graph/contributions.rs`
| # | Site | Statement | SQLite form / note |
|---|---|---|---|
| S35 | :146, :198 | stored receipt by (project, id[, actor]) | Same; `receipt` parsed from JSON text. |
| S36 | :72 | batch pairs `similarity(a.title,b.title) >= 0.88` over `unnest(...) WITH ORDINALITY` | Computed in Rust directly (`similarity` is a Rust function; O(n^2) over <= 200 items, no SQL needed). If kept in SQL: `json_each(?1) a JOIN json_each(?1) b ON json_extract(a.value,'$.type')=json_extract(b.value,'$.type') AND a.key<b.key WHERE similarity(...)>=?2`, indices = `key` (0-based, already the `ord-1` of Postgres). |
| S37 | :189 | advisory lock | Drop. |
| S38 | :193 | grant scopes for the token | Same. |
| S39 | :261, :567 | current node heads `h.id=ANY($2)` | `IN (SELECT value FROM json_each(?2))`. |
| S40 | :338 | active edges touching a node (heads) | Same. |
| S41 | :384 | duplicate probe: normalised title/alias equality OR `similarity(lower(normalize(n.title,NFKC)),$5) >= 0.88`, LIMIT 1 | `... AND (norm_title(n.title) IN (SELECT value FROM json_each(?4)) OR EXISTS (SELECT 1 FROM json_each(n.aliases) a WHERE norm_title(a.value) IN (SELECT value FROM json_each(?4))) OR similarity(norm_title(n.title), ?5) >= 0.88) LIMIT 1` (search.md 5.4 lists the two small normalisation differences). Uses index `graph_nodes_type`. |
| S42 | :438 | identity lookup (namespace, client_key) | Same. |
| S43 | :561 | current edge heads `h.id=ANY($2)` | json_each. |
| S44 | :599 | active head ids of a type | Same. |
| S45 | :651, :717 | INSERT head revision 1 | Same. |
| S46 | :666 | INSERT graph_identities | Same. |
| S47 | :673, :736 | head advance `revision=revision+1 WHERE revision=$3` | Same; `changes()==1` required. |
| S48 | :768 | INSERT graph_contributions | Same + `created_at = ?now`; archived guard trigger => CB451. |
| S49 | :902 | node id/type/lifecycle for ids | json_each. |
| S50 | :916 | active `derived_from` edges from ids | json_each. |
| S51 | :975 | active document pages by `properties->>'document'` | `->> '$.document' IN (SELECT value FROM json_each(?2))`. |
| S52 | :983 | active `part_of` edges between document pages | json_each; EXISTS subqueries unchanged. |
| S53 | :1125, :1150, :1174, :1194 | INSERT node / node provenance / edge / edge provenance | Same column lists; `graph_nodes` without `search`, `row_id` auto-assigned; JSON params as text; FTS triggers fire. |

### graph: reads (read.ts, visibility.ts, documents-read.ts, health.ts) -> `graph/{read,visibility,documents,health,search}.rs`
| # | Site | Statement | SQLite form / note |
|---|---|---|---|
| S54 | visibility.ts `graphVisibility` / `graphVisibilityIds` (CTE `n`, `e`) | heads join types, readContext/includeInactive switches, hand-written + marked public tests, document citation test with `regexp_matches` | Same CTE shape (`AS MATERIALIZED`); provenance via `json_group_array(json(p.locator) ORDER BY p.ordinal)`; `is_public` via EXISTS; citation test: Rust extracts cited ids per page and the query uses a bound JSON map, or (simpler, chosen) the visibility of document pages is evaluated in Rust after loading the candidate pages and the cited nodes (documents are <= PAGE_LIMIT rows). `$2::boolean` -> `?2` (0/1). |
| S55 | read.ts:212 `edges()` | edges among / incident to ids, relation and frontier filters, `LIMIT 601` | json_each for the id lists; `edgeCandidates` `ARRAY(SELECT unnest(ARRAY[from,to]))` -> `SELECT from_id ... UNION SELECT to_id ...`. |
| S56 | read.ts:296 `query()` | three shapes: ranked text search (tiers, cursor), traversal (`WITH RECURSIVE walk`, seeds <= 100), plain listing (filters, `id > cursor`, `graph_revision > since`) | Ranked: search.md section 4. Traversal: `WITH RECURSIVE` with `UNION` (dedup) and depth bound; `seed_candidates` LIMIT 101. Plain listing: same predicates with json_each for list filters. `layer=ANY($6)` -> `g.type IN (SELECT type FROM graph_node_types WHERE layer IN (SELECT value FROM json_each(?6)))`. |
| S57 | read.ts:376 `viewPage` | `type=ANY` + keyset `(created_at,id) < (cursor)` DESC, `LIMIT 101` | Same. |
| S58 | read.ts:463/476/484 `getNode` | node by id; incident edges with `id > edge_cursor` `LIMIT 301` | Same. |
| S59 | read.ts:524/533 `paths` | visible ids among a set; edges among them | Same; BFS stays in Rust. |
| S60 | read.ts:606 `changedSince` | UNION ALL of node revisions, newly marked public heads, edge revisions after `$4`; `ORDER BY graph_revision,kind,id,revision LIMIT/OFFSET` | Same SQL with `->> '$.kind'`; cursor `head:offset` unchanged. |
| S61 | read.ts:645 | `graph_code_retention` boundary | Same (table empty: never a retentionGap locally). |
| S62 | read.ts:672 | recent contributions keyset `(created_at,id) < ($2,$3)` | Same; ms timestamps (Node needed microseconds; SQLite stores ms, the keyset includes id so ties stay deterministic). |
| S63 | read.ts:679 `activity` | candidate CTEs with `CROSS JOIN LATERAL ... LIMIT 26`, `array_agg(...)[1:25]`, `bool_or`, `receipt->>'status'` | `activity_nodes AS (SELECT id,revision,contribution_id FROM (SELECT g.*, row_number() OVER (PARTITION BY g.contribution_id ORDER BY g.id) rn FROM graph_nodes g JOIN graph_node_heads h ... WHERE g.contribution_id IN (SELECT value FROM json_each(?4))) WHERE rn <= 26)`; same for edges; `nc`: `json_group_array(id)` over `row_number() <= 25`; `truncated`: `max(total > 25)`; empty arrays `'[]'`. |
| S64 | read.ts:778 | edge-head id page by `properties->>'contextNamespace'`, `since`, lifecycle | Same with `->> '$.contextNamespace'`. |
| S65 | read.ts:788 | visible edges of a page of ids | json_each. |
| S66 | documents-read.ts:138/148/155 | pages (`LIMIT PAGE_LIMIT+1`), cited nodes `id=ANY`, `part_of` edges among pages | Same with json_each; see S54 for citation visibility. |
| S67 | health.ts:99 | buckets orphans / staleOpen / activeHandoffs / unknownStatus with window functions; `$9::timestamptz - ($6 * interval '1 day')` | Same CTEs; the cutoff `now - 14 days` is computed in Rust and bound as ISO-ms text; `unknownStatus` bucket computed in Rust from the `k` rows with a non-empty status (vocabulary JSON test, 1.1); window functions unchanged. |

### board-sync (store.ts, agent.ts, http.ts) -> `boards.rs`
| # | Site | Statement | SQLite form / note |
|---|---|---|---|
| S68 | store.ts:48 | board + project + role (`modeFor` inputs) | Same; booleans as 0/1. |
| S69 | store.ts:80 | project visibility + role + archived | Same. |
| S70 | store.ts:143, agent.ts:420/707 | `SELECT seq FROM whiteboard_seq` | Same. |
| S71 | store.ts:186 | elements `seq > lastSeq ORDER BY seq` (resync) | Same (`whiteboard_elements_seq`). |
| S72 | store.ts:208/322 | elements `element_id = ANY($2::text[])` (+ `FOR UPDATE`) | json_each; drop `FOR UPDATE`. |
| S73 | store.ts:316, agent.ts:485 | advisory lock per board | Drop. |
| S74 | store.ts:376/383, agent.ts:679/684 | element UPDATE / INSERT (human / agent editor) | Rust first advances `whiteboard_seq` (`RETURNING seq`) and binds `seq`, `last_human_edit_at`; `"index"` quoted; RETURNING columns unchanged. Trigger errors map per 3.7. |
| S75 | store.ts:431/450/457 | file GET; file existence; file INSERT ... ON CONFLICT DO NOTHING | Same; existence check before the insert (quota trigger fires on conflicts too). |
| S76 | agent.ts:286/299 | board by id (`FOR SHARE`); boards page `id > $2 LIMIT 101` | Drop `FOR SHARE`; `($2 IS NULL OR id > $2)`. |
| S77 | agent.ts:332 | INSERT AI board RETURNING | Same; `source_board_ids` JSON; seq row from trigger. |
| S78 | agent.ts:363 | scene page `element_id COLLATE "C" > $2`, optional element filter, `LIMIT` | Drop COLLATE (BINARY). |
| S79 | agent.ts:426 | live elements `ORDER BY index COLLATE "C" NULLS FIRST, element_id` | `ORDER BY "index" NULLS FIRST, element_id`. |
| S80 | agent.ts:447 | files `sha256 = ANY($2)` | json_each. |
| S81 | agent.ts:494 | last fractional index `ORDER BY index DESC LIMIT 1` | `ORDER BY "index" DESC` (BINARY order = the npm `fractional-indexing` key order, which is ASCII). |
| S82 | agent.ts:523 | element `FOR UPDATE` | Drop clause. |
| S83 | http.ts:119 | boards of a project `ORDER BY surface DESC, created_at, id` | Same (`'human' > 'ai'` in BINARY order, so the human board stays first). |

Distinct kept statements: 83 rows above minus the DROP rows (S03, S12, S34) = 80 entries covering the 108 kept call sites (the ticket's "75 SQL snippets" estimate predates this per-site count). Reproduce the site list with the TypeScript-AST extraction described in search.md section 8.
