# cboard MVP prototype (throwaway)

A working, local-only slice of the product in `docs/product-definition.md`: projects with a **human board** (humans edit, agents read only) and an **AI board** (agents and editors edit), both real-time Excalidraw; a typed knowledge graph that only agents write (via MCP, contributions auto-apply unless they conflict) and humans only view; generated document views; token sharing. There is no built-in AI.

**Faked vs `docs/plans/local-milestone.md`:** login is a dropdown/cookie (`POST /api/login {userId}`, no passwords); state is one JSON file (`data/state.json`), no database, no migrations; single process, no auth hardening beyond loopback Host/Origin checks; "tokens" are plain strings in the state file; MCP is stateless Streamable HTTP with no OAuth; no tests of the browser UI. Delete anything here freely.

## Setup

```bash
npm ci                              # at the repo root
npm run dev -w @cboard/proto-mvp    # http://127.0.0.1:5400 (override with CBOARD_MVP_PORT)
```

State lives in `prototypes/mvp/data/state.json`; delete it to reseed. Checks: `npx tsc -p . --noEmit`, `npx vitest run --config vitest.config.ts` (in `prototypes/mvp`).

## Seeded users and tokens

| User | Role in "Field notes app" (private) | Role in "Urban heat islands study" (public) |
| --- | --- | --- |
| Dana | owner | owner |
| Marco | editor | editor |
| Riya | viewer | viewer |
| logged out | cannot see it | read-only |

Agent tokens: `cbp_dev_private_dana` (project `proj_field`), `cbp_dev_public_dana` (project `proj_heat`). A token's rights are the minimum of its scopes and Dana's current role. Agents can never write the human board or change sharing.

**Human edits are never overwritten by agents (owner decisions D-7/D-9).** On the AI board an agent may create new elements, but may not update or delete an element that was created by a human or whose latest edit was by a human; such ops are refused with `HUMAN_AUTHORED_ELEMENT` and the current element is returned.

## MCP

Endpoint: `http://127.0.0.1:5400/mcp` (POST only, JSON responses, bearer token or anonymous; loopback Host/Origin only; revoked or unknown token returns 401).

Tools: `list_projects`, `get_project`, `read_human_board`, `read_ai_board`, `apply_ai_board_ops`, `query_graph`, `get_graph_node`, `submit_contribution`, `get_contribution_status`, `render_view`. There is deliberately no tool that writes the human board.

Claude Code:

```bash
claude mcp add --transport http cboard http://127.0.0.1:5400/mcp --header "Authorization: Bearer cbp_dev_private_dana"
```

Other clients (from `docs/plans/local-milestone.md` section 5; **unverified**, port adjusted to 5400):

- Codex CLI: `~/.codex/config.toml` with `[mcp_servers.cboard]`, `url = "http://127.0.0.1:5400/mcp"` and a bearer-token env var.
- Cursor: `.cursor/mcp.json` = `{"mcpServers":{"cboard":{"url":"http://127.0.0.1:5400/mcp","headers":{"Authorization":"Bearer ${env:CBOARD_PAT}"}}}}`
- VS Code: `.vscode/mcp.json` = `{"servers":{"cboard":{"type":"http","url":"http://127.0.0.1:5400/mcp","headers":{"Authorization":"Bearer ${input:cboard-pat}"}}}}`

Optional code context: `npx tsx scripts/code-context.ts --project proj_field --token cbp_dev_private_dana --dir <path> [--server http://127.0.0.1:5400]` scans `.ts/.tsx` files (regex, no parser) and submits repository/file/symbol nodes with contains/imports edges (layer project_context, members only). It uses the REST contributions endpoint (`POST /api/projects/:id/contributions`) with the same validation and auto-apply path as the MCP `submit_contribution` tool (it does not go through MCP). Symbol titles include the relative file path so same-named symbols in different files do not collide. Re-running reports "already present" only when every conflict is a DUPLICATE_ENTITY against an existing node with the same client key; any other conflict is printed by code.

## 10-minute demo

The UI has tabs Human board / AI board / Graph / Documents / Activity and a Share button (built separately; this describes the intended behaviour).

1. **Live editing.** Open two browser windows, log in as Dana and as Marco, open "Field notes app" > Human board. Draw in one; it appears in the other with the other person's cursor.
2. **View only.** Log in as Riya in a third window: the board is visible but not editable.
3. **Public vs private.** In a logged-out window only "Urban heat islands study" is listed and readable (no editing, no project-context graph nodes); "Field notes app" is invisible.
4. **Agent loop.** Add the MCP server to Claude Code (above) and ask it to: read the human board of `proj_field`; add a few shapes to the AI board with `derived_from` set (they appear live in the AI board tab); try `apply_ai_board_ops` on the human board id (refused with `HUMAN_BOARD_READ_ONLY`); submit a `board_interpretation` contribution (appears in the Graph tab and as "Applied" in Activity); submit the same node again (comes back `returned` with `DUPLICATE_ENTITY`, shown as "Returned to agent", nothing applied).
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
