# cboard MVP prototype (throwaway)

A working, local-only slice of the product in `docs/product-definition.md`: projects with one or more **human boards** (humans edit, agents read only) and zero or more **AI boards** (agents and editors edit), each built from human boards and all real-time Excalidraw; a typed knowledge graph that only agents write (via MCP, contributions auto-apply unless they conflict) and humans only view; generated document views; token sharing. There is no built-in AI.

**Faked vs `docs/plans/local-milestone.md`:** login is a dropdown/cookie (`POST /api/login {userId}`, no passwords); state is one JSON file (`data/state.json`), no database, no migrations; single process, no auth hardening beyond loopback Host/Origin checks; "tokens" are plain strings in the state file; MCP is stateless Streamable HTTP with no OAuth; no tests of the browser UI. Delete anything here freely.

## Setup

```bash
npm ci                              # at the repo root
npm run dev -w @cboard/proto-mvp    # http://127.0.0.1:5400 (override with CBOARD_MVP_PORT)
```

State lives in `prototypes/mvp/data/state.json`; delete it to reseed. State files from before multi-board support are migrated on load (boards get default names "Human board" / "AI board"); delete the file to get the new seed boards. Checks: `npx tsc -p . --noEmit`, `npx vitest run --config vitest.config.ts` (in `prototypes/mvp`).

## Seeded users and tokens

| User | Role in "Field notes app" (private) | Role in "Urban heat islands study" (public) |
| --- | --- | --- |
| Dana | owner | owner |
| Marco | editor | editor |
| Riya | viewer | viewer |
| logged out | cannot see it | read-only |

Agent tokens: `cbp_dev_private_dana` (project `proj_field`), `cbp_dev_public_dana` (project `proj_heat`), `cbp_dev_cboard_dana` (project `proj_cboard`, scopes read + contribute). A token's rights are the minimum of its scopes and Dana's current role. Agents can never write the human board or change sharing.

**Human edits are never overwritten by agents (owner decisions D-7/D-9).** On the AI board an agent may create new elements, but may not update or delete an element that was created by a human (`HUMAN_AUTHORED_ELEMENT`, current element returned). Agents keep control of agent-created elements even after a human edited them (owner D-20), but every update/delete carries `base_version`; if the element changed since the agent read it, the op is refused as `STALE_ELEMENT` with the current element, so a later human edit wins and the agent must re-read.

## MCP

Endpoint: `http://127.0.0.1:5400/mcp` (POST only, JSON responses, bearer token or anonymous; loopback Host/Origin only; revoked or unknown token returns 401).

Tools (12): `list_projects()`, `get_project(project_id)`, `list_boards(project_id, include_archived?)`, `create_ai_board(project_id, name, source_board_ids?)`, `read_human_board(board_id | project_id)`, `read_ai_board(board_id | project_id)`, `apply_ai_board_ops(board_id, ops)`, `query_graph(project_id, ...)`, `get_graph_node(node_id)`, `submit_contribution(project_id, contribution)`, `get_contribution_status(contribution_id)`, `render_view(project_id, view)`. There is deliberately no tool that writes, creates, renames or archives a human board, and none that archives anything. The read tools take `board_id` (preferred); with only `project_id` they read the first non-archived board of that surface, and they refuse a board of the wrong surface (`WRONG_SURFACE`).

**Boards model.** A project has at least one human board and any number of AI boards. Each board has a name, `archived`, creator, and (AI boards) optional `sourceBoardIds`, the human boards it was built from (none for an agent's own board). Humans with editor+ create, rename and archive boards of both surfaces (REST: `GET/POST /api/projects/:id/boards`, `PATCH /api/boards/:boardId {name?, archived?}`); the last non-archived human board cannot be archived; archived boards are hidden by default, readable by id and never writable. Agents (token with `write_ai_board`, delegating user at least editor) may only create AI boards, may give `source_board_ids` (optional, as for humans; an agent can start its own AI board with none) that, if present, must be existing non-archived human boards of the same project, may rename only AI boards they created, and can never archive. Open clients pick up board changes by polling project detail every 5 s.

Claude Code:

```bash
claude mcp add --transport http cboard http://127.0.0.1:5400/mcp --header "Authorization: Bearer cbp_dev_private_dana"
```

Other clients (from `docs/plans/local-milestone.md` section 5; **unverified**, port adjusted to 5400):

- Codex CLI: `~/.codex/config.toml` with `[mcp_servers.cboard]`, `url = "http://127.0.0.1:5400/mcp"` and a bearer-token env var.
- Cursor: `.cursor/mcp.json` = `{"mcpServers":{"cboard":{"url":"http://127.0.0.1:5400/mcp","headers":{"Authorization":"Bearer ${env:CBOARD_PAT}"}}}}`
- VS Code: `.vscode/mcp.json` = `{"servers":{"cboard":{"type":"http","url":"http://127.0.0.1:5400/mcp","headers":{"Authorization":"Bearer ${input:cboard-pat}"}}}}`

Optional code context: `npx tsx scripts/code-context.ts --project proj_field --token cbp_dev_private_dana --dir <path> [--server http://127.0.0.1:5400]` scans `.ts/.tsx` files (regex, no parser) and submits repository/file/symbol nodes with contains/imports edges (layer project_context, members only). It uses the REST contributions endpoint (`POST /api/projects/:id/contributions`) with the same validation and auto-apply path as the MCP `submit_contribution` tool (it does not go through MCP). Symbol titles include the relative file path so same-named symbols in different files do not collide. Re-running reports "already present" only when every conflict is a DUPLICATE_ENTITY against an existing node with the same client key; any other conflict is printed by code.

## Dogfooding: cboard's own docs in `proj_cboard`

`proj_cboard` ("cboard", private, Dana owner only; boards "Product map" and "AI: Product map") is added to any existing `data/state.json` on startup (no reseed needed). `scripts/import-docs.ts` is a pure MCP client: it calls `submit_contribution` at `<server>/mcp` with a bearer token and never touches server code or state. It parses `docs/product-definition.md`, the owner decisions, `docs/plans/local-milestone.md` and `docs/research/*.md` deterministically (`scripts/docs-parse.ts`, no AI) into requirement, decision, task, risk, open issue, source and claim nodes with `depends_on`, `qualifies`, `supersedes`, `mentions`, `references` and `derived_from` edges, keyed `doc:<path>#<id>` so a rerun applies nothing. Each node carries a `repo` provenance entry (file path, `lines a-b @ <commit>` in `detail`). It prints applied / already present / other conflicts by code and the registry and provenance mismatches it had to work around.

```bash
npx tsx scripts/import-docs.ts --project proj_cboard --token cbp_dev_cboard_dana --repo ../.. [--server http://127.0.0.1:5400]
npx tsx scripts/code-context.ts --project proj_cboard --token cbp_dev_cboard_dana --dir ../../packages
```

## 10-minute demo

The UI has tabs Boards / Graph / Documents / Activity and a Share button. The Boards tab has a board switcher (grouped list on desktop, dropdown on tablet/phone); URLs are `#/p/:projectId/b/:boardId` (old `#/p/:id/human|ai` redirect to the first board). Seeded boards: Field notes app has "Product flow", "Interview notes" (human) and "AI: Product flow", "AI: Interview notes"; Urban heat has "Study design" and "AI: Study design".

1. **Live editing.** Open two browser windows, log in as Dana and as Marco, open "Field notes app" > Boards > Product flow (or add a board with "+ New board"; the other window sees it within 5 s). Draw in one; it appears in the other with the other person's cursor.
2. **View only.** Log in as Riya in a third window: the board is visible but not editable.
3. **Public vs private.** In a logged-out window only "Urban heat islands study" is listed and readable (no editing, no project-context graph nodes); "Field notes app" is invisible.
4. **Agent loop.** Add the MCP server to Claude Code (above) and ask it to: read a human board of `proj_field` by `board_id`; call `list_boards`, then `create_ai_board` with `source_board_ids` (or reuse the AI board built from that human board), or with no sources for its own board, and add a few shapes with `derived_from` set (they appear live in that AI board); try `apply_ai_board_ops` on a human board id (refused with `HUMAN_BOARD_READ_ONLY`); submit a `board_interpretation` contribution (appears in the Graph tab and as "Applied" in Activity); submit the same node again (comes back `returned` with `DUPLICATE_ENTITY`, shown as "Returned to agent", nothing applied).
5. **Revocation.** As Dana open Share, revoke the token, then ask Claude Code to call any cboard tool again: it fails with 401.

## Dependencies

- ws 8.22.1 (MIT)
- @types/ws 8.18.2 (MIT, dev)
- tsx 4.23.15 (MIT, dev)
- vitest 5.0.5 (reused from repo root)
- @excalidraw/excalidraw 0.18.1 (MIT)
- react, react-dom 19.3.1 (MIT); @types/react, @types/react-dom 19.3.0 (MIT, dev)
- cytoscape 3.34.4 (MIT, ships its own types)
- @modelcontextprotocol/server 2.4.0, @modelcontextprotocol/client 2.4.0, @modelcontextprotocol/node 2.1.2 (Apache-2.0)
- zod 4.6.7 (MIT)
- vite 8.3.5 (MIT, dev)
