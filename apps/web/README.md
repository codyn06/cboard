# @cboard/web

React + Vite web app for cboard. Run it from the repository root with `npm start` (this computer)
or `npm run start:mobile` (tablet or phone over HTTPS). See the root README's Quick start. Those
commands set up the database, build and start the API, and run Vite here. `/v1` and the board
WebSocket are proxied to `CBOARD_API_ORIGIN` (default `http://127.0.0.1:5394`), and the page is on
`CBOARD_WEB_PORT` (default 5393). Build: `npm run build:web` (output in `apps/web/dist/site`).

## Views

One app shell (`src/shell/`) with a project switcher, a command palette and three views per
project, each with its own address:

| Route                                  | View                                                            |
| -------------------------------------- | --------------------------------------------------------------- |
| `/projects/{id}/boards[/{boardId}]`    | Whiteboards (Excalidraw) with live sync, human and AI boards     |
| `/projects/{id}/graph[?node=&focus=]`  | Read-only knowledge graph; `focus=1` or `2` shows that many levels around the node |
| `/projects/{id}/docs[/{kind}]`         | Generated Requirements, Research, Plan and Handoff views (Markdown export) |
| `/` (anything else)                    | Graph of the first project you can see                           |
| `/legacy`                              | Preserved Phase 1 evidence workspace (`src/ui/`)                 |

The graph and board canvases share one navigation standard (`src/shell/CanvasNav.tsx`) for zoom
and fit with mouse, trackpad, keyboard, touch and pen.

## Sign-in

Development sessions only: the sign-in form takes a principal ID and the dev mint token from
`.env`. `npm start` prints a link that fills in the owner's ID. There is no production login.

## Code map

- `src/shell/`: app shell, routes, command palette, shared canvas navigation, design tokens
- `src/boards/`: board list, Excalidraw canvas, sync client and image files
- `src/graph/`: graph view (Cytoscape), cards and focus mode
- `src/docs/`: document views
- `src/ui/`, `src/board/`, `src/reassess/`: the legacy evidence workspace

## Rules

Humans only read the graph; agents write it through MCP contributions. Structural validity is never
shown as verification (INV-30). A drawn connector never becomes an evidence relationship (WB-09).

Browser specs: `npm run test:browser` (needs `CBOARD_PG_BIN`; specs in `tests/browser/`).
