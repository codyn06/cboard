# @cboard/web

React + Vite web app for cboard. `cboard serve` and the Tauri desktop app embed its build:
`npm run build:web` (output in `apps/web/dist/site`). For hot reload, see
[React dev server](../../docs/development.md#react-dev-server).

## Views

One app shell (`src/shell/`) with a project switcher, a command palette and three views per
project, each with its own address:

| Route                                  | View                                                            |
| -------------------------------------- | --------------------------------------------------------------- |
| `/projects/{id}/boards[/{boardId}]`    | Whiteboards (Excalidraw) with live sync, human and AI boards     |
| `/projects/{id}/graph[?node=&focus=]`  | Read-only knowledge graph; `focus=1` or `2` shows that many levels around the node |
| `/projects/{id}/docs[/{kind}]`         | Generated Requirements, Research, Plan and Handoff views (Markdown export) |
| `/` (anything else)                    | Graph of the first project you can see                           |

The graph and board canvases share one navigation standard (`src/shell/CanvasNav.tsx`) for zoom
and fit with mouse, trackpad, keyboard, touch and pen.

## Session

There is no login. The first read starts a local session in an HttpOnly cookie, and every write sends
the session's CSRF token.

## Code map

- `src/shell/`: app shell, routes, command palette, shared canvas navigation, design tokens
- `src/boards/`: board list, Excalidraw canvas, sync client and image files
- `src/graph/`: graph view (Cytoscape), cards and focus mode
- `src/docs/`: document views

## Rules

Humans only read the graph; agents write it through MCP contributions. Structural validity is never
shown as verification (INV-30). A drawn connector never becomes an evidence relationship (WB-09).

Unit tests: `npm test` (specs in `tests/unit/`).
