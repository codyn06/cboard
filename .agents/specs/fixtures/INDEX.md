# Golden fixtures (ticket 1a)

Captured from the Node server by `.agents/specs/tools/capture-golden.js` against a disposable PostgreSQL.
Ids, timestamps, tokens and session material are normalised: `<uuid:name>` / `<uuid#N>` (stable within one run), `<ts>`, `<epoch_s>`, `<epoch_ms>`, `<token>`, `<csrf>`, `<session_id>`, `<cookie>`.
Fixture shape: `{request:{method,path,headers,body}, response:{status,headers,body_format,body}, notes}`; WebSocket transcripts: `{request, response:{frames:[{dir,msg}],close,error}, notes}`.
Result ORDER of text-search results is not asserted by the Rust tests (see spec 3); compare id sets.

| Fixture | Request | Status | Notes |
|---|---|---|---|
| `meta/healthz.json` | `GET /healthz` | 200 |  |
| `meta/healthz-post.json` | `POST /healthz` | 405 |  |
| `session/auth-config.json` | `GET /v1/auth/config` | 404 | No Supabase configured: 404 (the web app then shows Share disabled). |
| `session/get-session-anonymous.json` | `GET /v1/session` | 401 | No cookie: 401. Local-mode Rust mints a cookie instead (spec-defined, see contract.md). |
| `session/dev-session-no-token.json` | `POST /v1/dev/session` | 401 |  |
| `session/dev-session-bad-token.json` | `POST /v1/dev/session` | 401 |  |
| `session/dev-session-non-member.json` | `POST /v1/dev/session` | 403 |  |
| `session/dev-session-bad-principal.json` | `POST /v1/dev/session` | 400 |  |
| `session/dev-session-owner.json` | `POST /v1/dev/session` | 201 | Dev-minted session (CBOARD_API_DEV_MINT_TOKEN). Body: principal_id, session_id, expires_at (epoch seconds), csrf_token. |
| `session/dev-session-editor.json` | `POST /v1/dev/session` | 201 |  |
| `session/dev-session-viewer.json` | `POST /v1/dev/session` | 201 |  |
| `session/dev-session-short-ttl.json` | `POST /v1/dev/session` | 201 | ttl_seconds 1..86400. |
| `session/dev-session-ttl-too-long.json` | `POST /v1/dev/session` | 400 |  |
| `session/get-session.json` | `GET /v1/session` | 200 | email and display_name are null without Supabase auth. |
| `session/get-session-garbage-cookie.json` | `GET /v1/session` | 401 |  |
| `session/mutation-no-session.json` | `POST /v1/projects` | 401 | No cookie on a mutation: 401 UNAUTHENTICATED. |
| `session/mutation-no-csrf.json` | `POST /v1/projects` | 403 | Cookie without x-cboard-csrf: see status/code. |
| `session/mutation-bad-csrf.json` | `POST /v1/projects` | 403 |  |
| `session/mutation-bad-origin.json` | `POST /v1/projects` | 403 | Origin outside the allow-list: 403 CROSS_SITE_REJECTED. |
| `session/mutation-sec-fetch-cross-site.json` | `POST /v1/projects` | 403 |  |
| `session/mutation-no-origin-no-fetch-site.json` | `POST /v1/projects` | 403 | Mutation with no Origin and no Sec-Fetch-Site; see status. |
| `session/mutation-wrong-content-type.json` | `POST /v1/projects` | 415 | JSON routes refuse other content types: 415 UNSUPPORTED_MEDIA_TYPE. |
| `session/mutation-bad-json.json` | `POST /v1/projects` | 400 | 400 BAD_JSON. |
| `session/mutation-body-too-large.json` | `POST /v1/projects` | 413 | 16384-byte cap for project create: 413 BODY_TOO_LARGE. |
| `session/put-unsupported.json` | `PUT /v1/projects` | 405 | 405 METHOD_NOT_ALLOWED. |
| `session/patch-unsupported.json` | `PATCH /v1/projects` | 405 |  |
| `session/delete-unsupported.json` | `DELETE /v1/session` | 405 |  |
| `session/unknown-route.json` | `GET /v1/nothing-here` | 404 |  |
| `session/device-projects.json` | `GET /v1/device/projects` | 200 | Dropped in Rust: 404. |
| `session/oauth-grants.json` | `GET /v1/oauth/grants` | 404 | Dropped in Rust: 404 (UI treats 404 as null). |
| `session/members-list.json` | `GET /v1/projects/<uuid:private-project>/members` | 404 | Node without Supabase auth answers 404. Rust shape is SPEC-DEFINED (spec 8.1 item 5). |
| `session/logout.json` | `POST /v1/session/logout` | 200 | Clears the cookie (Max-Age=0). The server is stateless: the old cookie stays valid until expiry. |
| `session/session-after-logout-old-cookie.json` | `GET /v1/session` | 200 | Stateless: old cookie still valid. |
| `projects/list-owner.json` | `GET /v1/graph/projects` | 200 | Items: id,title,visibility,readContext,owner_id,archived. |
| `projects/list-viewer.json` | `GET /v1/graph/projects` | 200 |  |
| `projects/list-anonymous.json` | `GET /v1/graph/projects` | 200 | Anonymous: public projects only. |
| `projects/create-invalid-title.json` | `POST /v1/projects` | 400 |  |
| `projects/create-invalid-visibility.json` | `POST /v1/projects` | 400 |  |
| `projects/create.json` | `POST /v1/projects` | 201 | 201 {id,title,visibility}; title trimmed. Creates default Human/AI boards. |
| `projects/create-public-default.json` | `POST /v1/projects` | 201 | visibility defaults to private. |
| `projects/list-after-create.json` | `GET /v1/graph/projects` | 200 |  |
| `projects/rename.json` | `POST /v1/projects/<uuid:created-project>/rename` | 200 | 200 {title}. |
| `projects/rename-invalid.json` | `POST /v1/projects/<uuid:created-project>/rename` | 400 |  |
| `projects/rename-not-found.json` | `POST /v1/projects/<uuid#4>/rename` | 404 |  |
| `projects/rename-as-viewer.json` | `POST /v1/projects/<uuid:private-project>/rename` | 403 |  |
| `projects/rename-bad-uuid.json` | `POST /v1/projects/not-a-uuid/rename` | 400 |  |
| `projects/visibility-public.json` | `POST /v1/projects/<uuid:created-project>/visibility` | 200 | 200 {visibility}. |
| `projects/visibility-private.json` | `POST /v1/projects/<uuid:created-project>/visibility` | 200 |  |
| `projects/visibility-invalid.json` | `POST /v1/projects/<uuid:created-project>/visibility` | 400 |  |
| `projects/display-name.json` | `POST /v1/account/display-name` | 200 | 200 {display_name}. |
| `projects/display-name-invalid.json` | `POST /v1/account/display-name` | 400 |  |
| `projects/session-after-display-name.json` | `GET /v1/session` | 200 |  |
| `projects/delete-not-archived.json` | `DELETE /v1/projects/<uuid:throwaway-project>` | 409 | Delete requires an archived project. |
| `projects/archive-as-viewer.json` | `POST /v1/projects/<uuid:private-project>/archive` | 403 |  |
| `projects/archive.json` | `POST /v1/projects/<uuid:throwaway-project>/archive` | 200 | 200 {ok:true}. |
| `projects/list-archived.json` | `GET /v1/graph/projects` | 200 | archived:true for the throwaway project. |
| `projects/rename-archived.json` | `POST /v1/projects/<uuid:throwaway-project>/rename` | 409 | CB409 on an archived project maps to 409 CONFLICT. |
| `projects/visibility-archived.json` | `POST /v1/projects/<uuid:throwaway-project>/visibility` | 409 |  |
| `projects/journal-create-archived.json` | `POST /v1/projects/<uuid:throwaway-project>/journal` | 409 | CB451 archived guard => 409 PROJECT_ARCHIVED. |
| `projects/token-issue-archived.json` | `POST /v1/projects/<uuid:throwaway-project>/tokens` | 409 |  |
| `projects/restore.json` | `POST /v1/projects/<uuid:throwaway-project>/restore` | 200 |  |
| `projects/archive-again.json` | `POST /v1/projects/<uuid:throwaway-project>/archive` | 200 |  |
| `projects/create-for-delete.json` | `POST /v1/projects` | 201 |  |
| `projects/archive-for-delete.json` | `POST /v1/projects/<uuid:delete-project>/archive` | 200 |  |
| `projects/delete-wrong-name.json` | `DELETE /v1/projects/<uuid:delete-project>` | 400 |  |
| `projects/delete-bad-body.json` | `DELETE /v1/projects/<uuid:delete-project>` | 400 |  |
| `projects/delete-content-type.json` | `DELETE /v1/projects/<uuid:delete-project>` | 415 |  |
| `projects/delete.json` | `DELETE /v1/projects/<uuid:delete-project>` | 200 | 200 {ok:true}. |
| `projects/list-after-delete.json` | `GET /v1/graph/projects` | 200 |  |
| `projects/create-over-limit.json` | `POST /v1/projects` | 409 | CB409 at 50 owned projects => 409 CONFLICT. |
| `tokens/list-empty.json` | `GET /v1/projects/<uuid:created-project>/tokens` | 200 | {your_role, tokens:[]}. |
| `tokens/issue-all-scopes.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 201 | 201; includes the secret `token` once; cache-control no-store. |
| `tokens/issue-read-only.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 201 |  |
| `tokens/issue-board-read.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 201 |  |
| `tokens/issue-default-days.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 201 | days defaults when omitted. |
| `tokens/issue-on-public-project.json` | `POST /v1/projects/<uuid:public-project>/tokens` | 201 |  |
| `tokens/issue-on-seed-private-project.json` | `POST /v1/projects/<uuid:private-project>/tokens` | 201 |  |
| `tokens/issue-bad-scope.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 400 |  |
| `tokens/issue-empty-scopes.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 400 |  |
| `tokens/issue-dup-scopes.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 400 |  |
| `tokens/issue-days-91.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 400 |  |
| `tokens/issue-days-0.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 400 |  |
| `tokens/issue-label-empty.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 400 |  |
| `tokens/issue-as-viewer.json` | `POST /v1/projects/<uuid:private-project>/tokens` | 201 |  |
| `tokens/issue-bearer-cannot-issue.json` | `POST /v1/projects/<uuid:created-project>/tokens` | 401 | Bearer tokens never reach the token routes (no session): 401. |
| `tokens/list.json` | `GET /v1/projects/<uuid:created-project>/tokens` | 200 | status in active\|expired\|revoked. |
| `tokens/list-as-viewer.json` | `GET /v1/projects/<uuid:private-project>/tokens` | 200 |  |
| `tokens/revoke.json` | `POST /v1/projects/<uuid:created-project>/tokens/<uuid#9>/revoke` | 200 | 200 {ok:true}. |
| `tokens/revoke-again.json` | `POST /v1/projects/<uuid:created-project>/tokens/<uuid#9>/revoke` | 404 | 404 NOT_FOUND no active token. |
| `tokens/revoke-bad-id.json` | `POST /v1/projects/<uuid:created-project>/tokens/not-a-uuid/revoke` | 400 |  |
| `tokens/list-after-revoke.json` | `GET /v1/projects/<uuid:created-project>/tokens` | 200 |  |
| `tokens/unknown-subroute.json` | `GET /v1/projects/<uuid:created-project>/tokens/<uuid#9>` | 404 |  |
| `tokens/use-revoked.json` | `GET /v1/graph/whoami` | 401 | Revoked token: 401 invalid_token. |
| `journal/list-empty.json` | `GET /v1/projects/<uuid:created-project>/journal` | 200 |  |
| `journal/create-did.json` | `POST /v1/projects/<uuid:created-project>/journal` | 201 | 201 entry; human journal. |
| `journal/create-plan.json` | `POST /v1/projects/<uuid:created-project>/journal` | 201 |  |
| `journal/create-invalid-kind.json` | `POST /v1/projects/<uuid:created-project>/journal` | 400 |  |
| `journal/create-empty-title.json` | `POST /v1/projects/<uuid:created-project>/journal` | 400 |  |
| `journal/create-too-many-tags.json` | `POST /v1/projects/<uuid:created-project>/journal` | 400 |  |
| `journal/create-as-viewer.json` | `POST /v1/projects/<uuid:private-project>/journal` | 403 |  |
| `journal/create-no-project-access.json` | `POST /v1/projects/<uuid#4>/journal` | 404 |  |
| `journal/list.json` | `GET /v1/projects/<uuid:created-project>/journal` | 200 | Newest first; next_cursor. |
| `journal/list-filtered.json` | `GET /v1/projects/<uuid:created-project>/journal?kind=plan&journal=human&limit=1` | 200 |  |
| `journal/list-unknown-param.json` | `GET /v1/projects/<uuid:created-project>/journal?bogus=1` | 400 |  |
| `journal/list-bad-limit.json` | `GET /v1/projects/<uuid:created-project>/journal?limit=1000` | 400 |  |
| `journal/list-as-anonymous.json` | `GET /v1/projects/<uuid:created-project>/journal` | 401 | No session: 401. |
| `journal/update.json` | `PATCH /v1/projects/<uuid:created-project>/journal/<uuid#13>` | 200 |  |
| `journal/update-not-found.json` | `PATCH /v1/projects/<uuid:created-project>/journal/<uuid#4>` | 404 |  |
| `journal/done-toggle.json` | `POST /v1/projects/<uuid:created-project>/journal/<uuid#14>/done` | 200 | Empty body toggles done on plans. |
| `journal/done-set-false.json` | `POST /v1/projects/<uuid:created-project>/journal/<uuid#14>/done` | 200 |  |
| `journal/done-on-non-plan.json` | `POST /v1/projects/<uuid:created-project>/journal/<uuid#13>/done` | 400 |  |
| `journal/delete.json` | `DELETE /v1/projects/<uuid:created-project>/journal/<uuid#13>` | 200 | 200 {ok:true} (archives the entry). |
| `journal/list-after-delete.json` | `GET /v1/projects/<uuid:created-project>/journal` | 200 |  |
| `journal/delete-again.json` | `DELETE /v1/projects/<uuid:created-project>/journal/<uuid#13>` | 404 |  |
| `journal/bearer-ignored.json` | `GET /v1/projects/<uuid:created-project>/journal` | 401 | Journal REST is session-only. |
| `graph/whoami.json` | `GET /v1/graph/whoami` | 200 |  |
| `graph/whoami-anonymous.json` | `GET /v1/graph/whoami` | 401 |  |
| `graph/whoami-cookie.json` | `GET /v1/graph/whoami` | 401 |  |
| `graph/whoami-bad-token.json` | `GET /v1/graph/whoami` | 401 |  |
| `graph/projects-token.json` | `GET /v1/graph/projects` | 200 |  |
| `graph/projects-anonymous.json` | `GET /v1/graph/projects` | 200 |  |
| `graph/project.json` | `GET /v1/graph/projects/<uuid:created-project>` | 200 | {project, registry:{layers,nodeTypes,relations}}. |
| `graph/project-anonymous-private.json` | `GET /v1/graph/projects/<uuid:created-project>` | 404 |  |
| `graph/project-public-anonymous.json` | `GET /v1/graph/projects/<uuid:public-project>` | 200 |  |
| `graph/project-other-token.json` | `GET /v1/graph/projects/<uuid:public-project>` | 200 |  |
| `graph/project-bad-uuid.json` | `GET /v1/graph/projects/zzz` | 404 |  |
| `graph/unknown-subroute.json` | `GET /v1/graph/projects/<uuid:created-project>/paths` | 404 | No REST routes for paths/changes/activity/health/guide/status: 404. |
| `graph/unknown-subroute-changes.json` | `GET /v1/graph/projects/<uuid:created-project>/changes` | 404 |  |
| `graph/unknown-top-route.json` | `GET /v1/graph/other` | 404 |  |
| `graph/delete-method.json` | `DELETE /v1/graph/projects/<uuid:created-project>` | 405 | 405 METHOD_NOT_ALLOWED Read-only endpoint. |
| `graph/put-method.json` | `PUT /v1/graph/projects/<uuid:created-project>/query` | 405 |  |
| `graph/contribute-basic.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | Receipt: contributionId,status,nodeIds,edgeIds,revision,conflicts,warnings. Bearer only; cookies ignored. |
| `graph/contribute-replay.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | Same id and same content: identical receipt, no new revision. |
| `graph/contribute-id-reused.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | IDEMPOTENCY_KEY_REUSED conflict. |
| `graph/contribute-duplicate-title.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | Probable duplicate (similarity >= 0.88 / equal normalised title): conflict, nothing applied. |
| `graph/contribute-duplicate-alias.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 |  |
| `graph/contribute-near-duplicate.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | Near-duplicate by similarity. |
| `graph/contribute-orphan-warning.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | Warnings ORPHAN_NODE and STATUS_UNKNOWN. |
| `graph/contribute-weak-relation.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | Warning WEAK_RELATION. |
| `graph/contribute-unknown-node.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 |  |
| `graph/contribute-invalid-shape.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 |  |
| `graph/contribute-unknown-field.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 |  |
| `graph/contribute-read-only-token.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 403 |  |
| `graph/contribute-anonymous.json` | `POST /v1/graph/projects/<uuid:public-project>/contributions` | 403 |  |
| `graph/contribute-cookie-ignored.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 404 | Writes ignore cookies: anonymous => 401/403. |
| `graph/contribute-wrong-content-type.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 415 | 415 CONTENT_TYPE. |
| `graph/contribute-invalid-json.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 400 | 400 INVALID_JSON. |
| `graph/contribute-too-large.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 413 | > 200000 bytes: 413 SIZE_LIMIT. |
| `graph/contribute-publish-as-ro-editor.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 |  |
| `graph/contribute-document-page.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | Document pages: layer documents, [[cite:<uuid>]] needs derived_from edges. |
| `graph/contribute-uncited-page.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | UNCITED_PARAGRAPH warning. |
| `graph/contribute-revision.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | Revision of an existing node (expectedRevision must equal the head). Cited document pages become stale. |
| `graph/contribute-stale-revision.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | expectedRevision no longer the head: conflict. |
| `graph/contribute-withdraw.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | lifecycle withdrawn needs a reason. |
| `graph/contribute-merged-into.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 | lifecycle merged_into keeps mergedInto pointing at the surviving node. |
| `graph/contribute-withdraw-no-reason.json` | `POST /v1/graph/projects/<uuid:created-project>/contributions` | 200 |  |
| `graph/query-all.json` | `GET /v1/graph/projects/<uuid:created-project>/query` | 200 |  |
| `graph/query-text.json` | `GET /v1/graph/projects/<uuid:created-project>/query?text=pelicans` | 200 | Ranked text search; order not byte-compared. |
| `graph/query-text-phrase.json` | `GET /v1/graph/projects/<uuid:created-project>/query?text=%22quartz%20sampling%22` | 200 |  |
| `graph/query-text-exclude.json` | `GET /v1/graph/projects/<uuid:created-project>/query?text=claim%20-pelicans` | 200 |  |
| `graph/query-text-short.json` | `GET /v1/graph/projects/<uuid:created-project>/query?text=qu` | 200 | Short query fallback (substring). |
| `graph/query-text-stem.json` | `GET /v1/graph/projects/<uuid:created-project>/query?text=migrating` | 200 | English stemming. |
| `graph/query-text-typo.json` | `GET /v1/graph/projects/<uuid:created-project>/query?text=pelcans` | 200 | Trigram similarity tier. |
| `graph/query-types.json` | `GET /v1/graph/projects/<uuid:created-project>/query?types=claim,decision` | 200 |  |
| `graph/query-layers.json` | `GET /v1/graph/projects/<uuid:created-project>/query?layers=planning` | 200 |  |
| `graph/query-statuses.json` | `GET /v1/graph/projects/<uuid:created-project>/query?statuses=open` | 200 |  |
| `graph/query-limit-cursor.json` | `GET /v1/graph/projects/<uuid:created-project>/query?limit=2` | 200 | nextCursor pagination. |
| `graph/query-traverse.json` | `GET /v1/graph/projects/<uuid:created-project>/query?node_id=<uuid#15>&depth=1&direction=in` | 200 |  |
| `graph/query-traverse-relations.json` | `GET /v1/graph/projects/<uuid:created-project>/query?node_id=<uuid#15>&depth=2&direction=both&relations=answers,supports` | 200 |  |
| `graph/query-since.json` | `GET /v1/graph/projects/<uuid:created-project>/query?since=1` | 200 |  |
| `graph/query-include-inactive.json` | `GET /v1/graph/projects/<uuid:created-project>/query?include_inactive=true` | 200 |  |
| `graph/query-invalid.json` | `GET /v1/graph/projects/<uuid:created-project>/query?bogus=1` | 400 | 400 INVALID_QUERY. |
| `graph/query-invalid-depth.json` | `GET /v1/graph/projects/<uuid:created-project>/query?depth=9` | 400 |  |
| `graph/query-bad-cursor.json` | `GET /v1/graph/projects/<uuid:created-project>/query?cursor=<uuid#4>` | 200 |  |
| `graph/query-anonymous-public.json` | `GET /v1/graph/projects/<uuid:public-project>/query` | 200 |  |
| `graph/query-cookie-read.json` | `GET /v1/graph/projects/<uuid:created-project>/query?types=claim` | 200 | Session cookie accepted for GET reads. |
| `graph/node.json` | `GET /v1/graph/projects/<uuid:created-project>/nodes/<uuid#16>` | 200 | {node, edges, ...}. |
| `graph/node-inactive.json` | `GET /v1/graph/projects/<uuid:created-project>/nodes/<uuid#25>?include_inactive=true` | 200 |  |
| `graph/node-missing.json` | `GET /v1/graph/projects/<uuid:created-project>/nodes/<uuid#4>` | 404 |  |
| `graph/node-bad-id.json` | `GET /v1/graph/projects/<uuid:created-project>/nodes/zzz` | 400 |  |
| `graph/edges.json` | `GET /v1/graph/projects/<uuid:created-project>/edges` | 200 |  |
| `graph/edges-limit.json` | `GET /v1/graph/projects/<uuid:created-project>/edges?limit=2` | 200 |  |
| `graph/edges-namespace.json` | `GET /v1/graph/projects/<uuid:created-project>/edges?namespace=default&limit=5` | 200 |  |
| `graph/edges-layers-since.json` | `GET /v1/graph/projects/<uuid:created-project>/edges?layers=research&since=0` | 200 |  |
| `graph/edges-include-inactive.json` | `GET /v1/graph/projects/<uuid:created-project>/edges?include_inactive=true` | 200 |  |
| `graph/documents-tree.json` | `GET /v1/graph/projects/<uuid:created-project>/documents` | 200 |  |
| `graph/documents-page.json` | `GET /v1/graph/projects/<uuid:created-project>/documents/prd/pages/<uuid#34>` | 200 |  |
| `graph/documents-page-missing.json` | `GET /v1/graph/projects/<uuid:created-project>/documents/prd/pages/<uuid#4>` | 404 |  |
| `graph/documents-export.json` | `GET /v1/graph/projects/<uuid:created-project>/documents/prd/export` | 200 | Markdown text, content-type text/markdown. |
| `graph/documents-export-missing.json` | `GET /v1/graph/projects/<uuid:created-project>/documents/nope/export` | 404 |  |
| `graph/view-prd.json` | `GET /v1/graph/projects/<uuid:created-project>/views/prd` | 200 |  |
| `graph/view-plan.json` | `GET /v1/graph/projects/<uuid:created-project>/views/plan` | 200 |  |
| `graph/view-research.json` | `GET /v1/graph/projects/<uuid:created-project>/views/research` | 200 |  |
| `graph/view-handoff.json` | `GET /v1/graph/projects/<uuid:created-project>/views/handoff` | 200 |  |
| `graph/view-invalid.json` | `GET /v1/graph/projects/<uuid:created-project>/views/other` | 400 |  |
| `graph/node-visibility-publish.json` | `PUT /v1/projects/<uuid:created-project>/nodes/<uuid#17>/visibility` | 200 | Session + CSRF, JSON {public:boolean}. |
| `graph/node-visibility-unpublish.json` | `PUT /v1/projects/<uuid:created-project>/nodes/<uuid#17>/visibility` | 200 |  |
| `graph/node-visibility-invalid.json` | `PUT /v1/projects/<uuid:created-project>/nodes/<uuid#17>/visibility` | 400 |  |
| `graph/node-visibility-as-viewer.json` | `PUT /v1/projects/<uuid:private-project>/nodes/<uuid#17>/visibility` | 403 |  |
| `graph/node-visibility-missing-node.json` | `PUT /v1/projects/<uuid:created-project>/nodes/<uuid#4>/visibility` | 404 |  |
| `graph/public-query-anonymous.json` | `GET /v1/graph/projects/<uuid:public-project>/query?text=claim` | 200 | Anonymous readers see only nodes marked public. |
| `graph/public-edges-anonymous.json` | `GET /v1/graph/projects/<uuid:public-project>/edges` | 200 |  |
| `graph/public-query-member.json` | `GET /v1/graph/projects/<uuid:public-project>/query?text=claim` | 200 |  |
| `graph/public-node-hidden-anonymous.json` | `GET /v1/graph/projects/<uuid:public-project>/nodes/<uuid#43>` | 404 | Non-public node of a public project: not found for anonymous. |
| `boards/list.json` | `GET /v1/projects/<uuid:created-project>/boards` | 200 | {projectId, boards:[{id,projectId,surface,name,sourceBoardIds,mode}]} (camelCase) — default Human + AI boards. |
| `boards/list-anonymous-private.json` | `GET /v1/projects/<uuid:created-project>/boards` | 401 |  |
| `boards/list-anonymous-public.json` | `GET /v1/projects/<uuid:public-project>/boards` | 200 |  |
| `boards/list-bearer-rejected.json` | `GET /v1/projects/<uuid:created-project>/boards` | 403 | Agents never use board HTTP: 403 BROWSER_ONLY. |
| `boards/list-cross-site.json` | `GET /v1/projects/<uuid:created-project>/boards` | 403 | 403 CROSS_SITE. |
| `boards/list-bad-session.json` | `GET /v1/projects/<uuid:created-project>/boards` | 401 | Invalid session cookie: 401 UNAUTHENTICATED. |
| `boards/list-bad-project.json` | `GET /v1/projects/zzz/boards` | 404 |  |
| `boards/list-method.json` | `POST /v1/projects/<uuid:created-project>/boards` | 405 |  |
| `boards/file-put-new.json` | `PUT /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 201 | 201 on new, 200 when it already exists. |
| `boards/file-put-existing.json` | `PUT /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 200 |  |
| `boards/file-put-hash-mismatch.json` | `PUT /v1/boards/<uuid:human-board>/files/0000000000000000000000000000000000000000000000000000000000000000` | 400 | 400 HASH_MISMATCH. |
| `boards/file-put-bad-hash.json` | `PUT /v1/boards/<uuid:human-board>/files/not-a-hash` | 400 | 400 BAD_HASH. |
| `boards/file-put-empty.json` | `PUT /v1/boards/<uuid:human-board>/files/e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` | 400 | 400 EMPTY_BODY. |
| `boards/file-put-unsupported-type.json` | `PUT /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 415 | 415 UNSUPPORTED_MEDIA_TYPE. |
| `boards/file-put-viewer.json` | `PUT /v1/boards/<uuid#49>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 403 | Viewer role cannot write files (READ_ONLY 403). |
| `boards/file-put-non-member.json` | `PUT /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 404 | Not a member of the board's project: 404. |
| `boards/file-put-bad-origin.json` | `PUT /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 403 | 403 CROSS_SITE. |
| `boards/file-put-no-csrf.json` | `PUT /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 403 |  |
| `boards/file-put-bearer.json` | `PUT /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 403 | 403 BROWSER_ONLY. |
| `boards/file-put-too-large.json` | `PUT /v1/boards/<uuid:human-board>/files/522eedfd978c8d224a0e7c00079b5b29ebf939835f4238e967f808be9b835788` | 413 | > 5 MiB: 413 (see code). |
| `boards/file-get.json` | `GET /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 200 | Raw bytes with the stored content-type. |
| `boards/file-get-missing.json` | `GET /v1/boards/<uuid:human-board>/files/1111111111111111111111111111111111111111111111111111111111111111` | 404 |  |
| `boards/file-get-anonymous-private.json` | `GET /v1/boards/<uuid:human-board>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 401 |  |
| `boards/file-get-bad-hash.json` | `GET /v1/boards/<uuid:human-board>/files/zzz` | 404 |  |
| `boards/file-get-bad-board.json` | `GET /v1/boards/<uuid#4>/files/b07d6ed64377780be8ad2ffde9a5ad19939302d72dfad32b22c2ee47b43fe33a` | 404 |  |
| `ws/hello-ops-ack.json` | `WS /ws/boards/<uuid:human-board>` | 1005 | Owner session: hello->snapshot, ops->ack (accepted/stale), ping->pong. el-1 v1 again with a new nonce is a same-version conflict (stale/tie). |
| `ws/two-clients-owner-side.json` | `WS /ws/boards/<uuid:human-board>` | 1005 | Owner A with lastSeq=0 gets a delta-style snapshot; B is a non-member: see two-clients-nonmember-side. |
| `ws/two-clients-nonmember-side.json` | `WS /ws/boards/<uuid:human-board>` | 4404 | Non-member session on a private project: socket accepted then closed 4403, no snapshot. |
| `ws/convergence-client-a.json` | `WS /ws/boards/<uuid:seed-human-board>` | 1005 | Seed private project, owner (client A). Delta fan-out, presence relay, same-version stale reject. |
| `ws/convergence-client-b.json` | `WS /ws/boards/<uuid:seed-human-board>` | 1005 | Seed private project, editor (client B). |
| `ws/viewer-read-only.json` | `WS /ws/boards/<uuid:seed-human-board>` | 1005 | Viewer: snapshot mode read; ops rejected read_only. |
| `ws/anonymous-public-read.json` | `WS /ws/boards/<uuid:public-human-board>` | 1005 | Anonymous read of a public project board: mode read, ops rejected read_only. |
| `ws/anonymous-private-denied.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4401 | Anonymous on a private project: close 4401/4403. |
| `ws/board-not-found.json` | `WS /ws/boards/<missing>` | 4404 | Close 4404. |
| `ws/bad-frame.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4400 | Invalid JSON: close 4400. |
| `ws/wrong-protocol.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4400 | protocol != 1: close 4400. |
| `ws/second-hello.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4400 | One hello per connection: second closes 4400. |
| `ws/ops-before-hello.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4408 | A frame before hello (other than hello): see close code; no hello within 10 s closes 4408. |
| `ws/invalid-session.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4401 | Invalid cookie: close 4401. |
| `ws/bad-origin.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4403 | Origin outside the allow-list. |
| `ws/frame-too-large.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4413 | Frame > 1 MiB: close 4413 (or ws-level 1009). |
| `ws/element-too-large.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4413 | Element JSON > 262144 bytes: rejected too_large. An id > 128 chars is a protocol violation (close 4400). |
| `ws/rate-limit-ops.json` | `WS /ws/boards/<uuid:seed-human-board>` | 1005 | Token bucket 30 batches/s, burst 60: later batches are acked with every element rejected rate_limited (current:null), nothing written. |
| `ws/rate-limit-frames.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4429 | 120 frames/s, burst 240 then close 4429; more than 32 pending frames also close 4429 (queue_full). The 8 MiB unsent-buffer close 1013 is spec-defined, not captured. |
| `ws/ai-board-human-edit.json` | `WS /ws/boards/<uuid:ai-board>` | 1005 | Humans can edit the AI board over the socket (meta.authorKind human). |
| `ws/role-change-then-revoke.json` | `WS /ws/boards/<uuid:seed-human-board>` | 4403 | Role change pushes perm; ops then rejected read_only; revoked membership closes 4403 (no ack/snapshot). |
| `ws/archived-degrades-to-read.json` | `WS /ws/boards/<uuid:seed-human-board>` | 1005 | Archived project: owner socket is read mode; ops rejected read_only. |
| `mcp/protocol/initialize.json` | `POST /mcp` | 200 | Full initialize result (protocolVersion, capabilities, serverInfo, instructions). |
| `mcp/protocol/initialize-old-version.json` | `POST /mcp` | 200 | Older protocol version negotiation. |
| `mcp/protocol/initialize-anonymous.json` | `POST /mcp` | 200 | Anonymous initialize is allowed. |
| `mcp/protocol/initialize-project-url.json` | `POST /mcp/p/<uuid:created-project>` | 200 |  |
| `mcp/protocol/notification-initialized.json` | `POST /mcp` | 202 | Notifications: 202 with empty body. |
| `mcp/protocol/ping.json` | `POST /mcp` | 200 |  |
| `mcp/protocol/tools-list.json` | `POST /mcp` | 200 | All 23 tools: name, description, inputSchema, annotations. |
| `mcp/protocol/tools-list-anonymous.json` | `POST /mcp` | 200 | Anonymous callers still see the full list. |
| `mcp/protocol/prompts-list.json` | `POST /mcp` | 200 |  |
| `mcp/protocol/prompts-get-orient.json` | `POST /mcp` | 200 |  |
| `mcp/protocol/prompts-get-record.json` | `POST /mcp` | 200 |  |
| `mcp/protocol/prompts-get-invalid.json` | `POST /mcp` | 200 |  |
| `mcp/protocol/prompts-get-unknown.json` | `POST /mcp` | 200 |  |
| `mcp/protocol/resources-list.json` | `POST /mcp` | 200 | Resources are not offered. |
| `mcp/protocol/unknown-method.json` | `POST /mcp` | 200 | JSON-RPC -32601. |
| `mcp/protocol/tools-call-unknown-tool.json` | `POST /mcp` | 200 |  |
| `mcp/protocol/tools-call-bad-arguments.json` | `POST /mcp` | 200 | Schema validation failure surface. |
| `mcp/protocol/invalid-json-authenticated.json` | `POST /mcp` | 400 | Authenticated invalid JSON. |
| `mcp/protocol/invalid-json-anonymous.json` | `POST /mcp` | 400 | Anonymous invalid JSON: 400 INVALID_JSON. |
| `mcp/protocol/batch-anonymous.json` | `POST /mcp` | 400 | Anonymous batches: 400 BATCH_NOT_ALLOWED. |
| `mcp/protocol/batch-authenticated.json` | `POST /mcp` | 200 | Authenticated batch behaviour of the SDK transport. |
| `mcp/protocol/not-a-jsonrpc-message.json` | `POST /mcp` | 400 |  |
| `mcp/protocol/missing-accept-header.json` | `POST /mcp` | 406 | Accept without text/event-stream. |
| `mcp/protocol/get-method.json` | `GET /mcp` | 405 | GET: 405 {code:METHOD_NOT_ALLOWED}. |
| `mcp/protocol/delete-method.json` | `DELETE /mcp` | 405 |  |
| `mcp/protocol/put-method.json` | `PUT /mcp` | 405 |  |
| `mcp/protocol/bad-token.json` | `POST /mcp` | 401 | 401 invalid_token. |
| `mcp/protocol/malformed-authorization.json` | `POST /mcp` | 401 |  |
| `mcp/protocol/bad-host.json` | `POST /mcp` | 403 | Host allow-list (loopback by default). |
| `mcp/protocol/bad-origin.json` | `POST /mcp` | 403 |  |
| `mcp/protocol/project-url-token-other-project.json` | `POST /mcp/p/<uuid:public-project>` | 403 | A token used on another project's URL. |
| `mcp/protocol/project-url-anonymous.json` | `POST /mcp/p/<uuid:created-project>` | 200 | Project URL without credentials (OAuth off): behaves like /mcp. |
| `mcp/protocol/anonymous-body-too-large.json` | `POST /mcp` | 413 | Anonymous body > 1 MiB: 413 SIZE_LIMIT. |
| `mcp/protocol/anonymous-body-timeout.json` | `POST /mcp` | 408 | Anonymous read deadline 10 s: 408 REQUEST_TIMEOUT. |
| `mcp/tools/list_projects.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_projects-anonymous.json` | `POST /mcp` | 200 |  |
| `mcp/tools/whoami.json` | `POST /mcp` | 200 |  |
| `mcp/tools/whoami-anonymous.json` | `POST /mcp` | 401 | Protected tool without a token: 401 invalid_token. |
| `mcp/tools/whoami-read-only.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_project.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_project-anonymous-private.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_project-anonymous-public.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_project-other-project.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_project-bad-uuid.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_guide.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_guide-anonymous.json` | `POST /mcp` | 200 |  |
| `mcp/tools/query_graph.json` | `POST /mcp` | 200 |  |
| `mcp/tools/query_graph-types.json` | `POST /mcp` | 200 |  |
| `mcp/tools/query_graph-traverse.json` | `POST /mcp` | 200 |  |
| `mcp/tools/query_graph-invalid.json` | `POST /mcp` | 200 |  |
| `mcp/tools/query_graph-anonymous-public.json` | `POST /mcp` | 200 |  |
| `mcp/tools/query_graph-anonymous-private.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_graph_node.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_graph_node-missing.json` | `POST /mcp` | 200 |  |
| `mcp/tools/query_graph_edges.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_paths.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_paths-no-path.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_paths-invalid-depth.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_changed_since.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_changed_since-cursor.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_activity.json` | `POST /mcp` | 200 |  |
| `mcp/tools/graph_health.json` | `POST /mcp` | 200 |  |
| `mcp/tools/render_view.json` | `POST /mcp` | 200 |  |
| `mcp/tools/render_view-invalid-slug.json` | `POST /mcp` | 200 |  |
| `mcp/tools/render_view-raw-listing.json` | `POST /mcp` | 200 |  |
| `mcp/tools/submit_contribution.json` | `POST /mcp` | 200 |  |
| `mcp/tools/submit_contribution-b64.json` | `POST /mcp` | 200 |  |
| `mcp/tools/submit_contribution-conflict.json` | `POST /mcp` | 200 |  |
| `mcp/tools/submit_contribution-read-only.json` | `POST /mcp` | 200 |  |
| `mcp/tools/submit_contribution-anonymous.json` | `POST /mcp` | 401 |  |
| `mcp/tools/submit_contribution-neither.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_contribution_status.json` | `POST /mcp` | 200 |  |
| `mcp/tools/get_contribution_status-missing.json` | `POST /mcp` | 200 |  |
| `mcp/tools/add_journal_entry.json` | `POST /mcp` | 200 |  |
| `mcp/tools/add_journal_entry-read-only.json` | `POST /mcp` | 200 |  |
| `mcp/tools/add_journal_entry-invalid.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_journal_entries.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_journal_entries-ai-limit.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_journal_entries-limit-11.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_journal_entries-board-read.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_journal_entries-anonymous.json` | `POST /mcp` | 401 |  |
| `mcp/tools/update_journal_entry.json` | `POST /mcp` | 200 |  |
| `mcp/tools/update_journal_entry-human-entry.json` | `POST /mcp` | 200 |  |
| `mcp/tools/update_journal_entry-missing.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_boards.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_boards-board-read.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_boards-graph-only-token.json` | `POST /mcp` | 200 |  |
| `mcp/tools/list_boards-anonymous-public.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_human_board.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_human_board-limit.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_human_board-element.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_human_board-wrong-surface.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_human_board-board-read-token.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_human_board-graph-only-token.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_human_board-missing.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_ai_board.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_human_board-anonymous-private.json` | `POST /mcp` | 200 |  |
| `mcp/tools/create_ai_board.json` | `POST /mcp` | 200 |  |
| `mcp/tools/create_ai_board-read-only.json` | `POST /mcp` | 200 |  |
| `mcp/tools/create_ai_board-bad-source.json` | `POST /mcp` | 200 |  |
| `mcp/tools/create_ai_board-empty-name.json` | `POST /mcp` | 200 |  |
| `mcp/tools/read_ai_board-created.json` | `POST /mcp` | 200 |  |
| `mcp/tools/apply_ai_board_ops-create.json` | `POST /mcp` | 200 |  |
| `mcp/tools/apply_ai_board_ops-update.json` | `POST /mcp` | 200 |  |
| `mcp/tools/apply_ai_board_ops-stale.json` | `POST /mcp` | 200 |  |
| `mcp/tools/apply_ai_board_ops-delete.json` | `POST /mcp` | 200 |  |
| `mcp/tools/apply_ai_board_ops-human-board.json` | `POST /mcp` | 200 |  |
| `mcp/tools/apply_ai_board_ops-invalid-element.json` | `POST /mcp` | 200 |  |
| `mcp/tools/apply_ai_board_ops-read-only.json` | `POST /mcp` | 200 |  |
| `mcp/tools/apply_ai_board_ops-too-many-ops.json` | `POST /mcp` | 200 |  |
| `mcp/tools/render_board_snapshot.json` | `POST /mcp` | 200 | SNAPSHOT_UNAVAILABLE is an isError tool result inside HTTP 200 (snapshots off). |
| `mcp/tools/render_board_snapshot-read-only-token.json` | `POST /mcp` | 200 |  |
| `mcp/tools/archived-submit_contribution.json` | `POST /mcp` | 200 | CB451: archived project refuses writes (PROJECT_ARCHIVED). |
| `mcp/tools/archived-add_journal_entry.json` | `POST /mcp` | 200 |  |
| `mcp/tools/archived-create_ai_board.json` | `POST /mcp` | 200 |  |
| `mcp/tools/archived-query_graph.json` | `POST /mcp` | 200 | Reads still work on an archived project. |
| `mcp/tools/forbidden-other-project.json` | `POST /mcp` | 200 | Token for project A used with project B's id: 403/401. |
| `mcp/tools/seed-token-whoami.json` | `POST /mcp` | 200 |  |
| `mcp/tools/public-token-query-own.json` | `POST /mcp` | 200 |  |
| `policy/truth-table.json` | `- evaluateGraphPolicy` | - | 10752 rows |
| `similarity/pairs.json` | `- pg similarity()` | - | 62 pairs |
| `frac-index/frac-index.json` | `- generateKeyBetween` | - | fractional-indexing vectors |
