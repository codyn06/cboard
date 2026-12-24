# Unified Rust scene graph + Leptos (2026-12-08)

Status: **recorded owner decision** (2026-12-08). Supersedes the canvas implementation choice
of [product-redefinition-2026-11-02.md](product-redefinition-2026-11-02.md) answer 8
(Excalidraw 0.18.1 + custom WebSocket sync) for new work. The rest of that record stands.

**Item 2 is superseded (owner, 2026-12-24):** the GPUI desktop app replaces `/next` as the primary
client, and the parity goal is dropped. The other items stand. See
[the product definition](../product-definition.md), section 2.

## Decision

The owner chose **"Unified Rust Scene Graph + Leptos (`/next` alongside `apps/web` until
parity)"** for the local-first platform:

| # | Question | Owner answer | Consequence |
| --- | --- | --- | --- |
| 1 | Human-editable surfaces (notebook, journal, canvas, PDF annotation, design studio) | **One Loro scene document per project.** A single `LoroTree` holds every surface; rich text is `LoroText` with marks; design tokens and backlinks are Loro maps. | The CRDT document is the source of truth for the scene. SQLite keeps a snapshot, an append-only oplog and rebuildable projections (`scene_nodes`, `scene_links`, FTS5 trigram index). |
| 2 | Frontend | **Leptos (Rust/WASM), mounted at `/next`** while `apps/web` keeps serving `/`. | `apps/web`, `packages/` and `tests/unit/` are not deleted in this migration (Option B). The cutover happens when `/next` reaches parity. |
| 3 | Agent graph vs scene | **Separate (D-17 holds).** | MCP `write_scene_ops` writes only the scene. Graph changes still go through `submit_contribution`. Scene text can reference graph nodes with `[[wikilink:<id>]]` and `[[cite:<id>]]`. |
| 4 | Legacy whiteboards and journal | **Imported into the scene, legacy tables kept.** | Migration 3 runs a deterministic first import (Phase A). Server start adds rows written since then (Phase B). Legacy rows are never modified. |
| 5 | Presence | **Ephemeral relay frames, never persisted.** | Cursor, selection, live-stroke and asset-notify frames (tags `0x03`, `0x04`) pass through the relay without storage. |
| 6 | Code-context CLI | **Pure Rust** (`cboard` binary). | The `@codyn06/cboard` npm package is retired; the owner deprecates it manually. |

## Why

- One CRDT document gives every surface the same merge, sync and undo model, and agents get
  one tool family instead of one per surface.
- A Rust frontend shares the scene types and codecs with the server and desktop shell.
- Keeping `apps/web` live until parity avoids a period without a working UI.

## Not decided here

- Computed Auto Layout for design frames (`inspect_ui_frame` reports stored geometry).
- Design-token editing UI and MCP writes to tokens.
- Retirement date for `apps/web`.

See [ADR 0004](../adr/0004-unified-scene-graph.md).
