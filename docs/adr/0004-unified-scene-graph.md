---
status: accepted
---
# One Loro scene document per project

Notebooks, canvases, typed documents, PDF annotations and design frames live in one Loro document per
project: a tree of typed nodes (`SceneNodeKind`), rich text, and maps for design tokens and backlinks.
Owner decision 2026-12-08.

One document gives every surface the same merge and sync behaviour, and gives agents one set of
tools instead of one per surface. The agent graph stays separate: scene writes never change it.

## Storage

The Loro document is the source of truth. SQLite stores its snapshot (`project_crdt_state`), a log of
updates that is folded into the snapshot every 1,000 entries (`project_crdt_oplog`), and copies for
reading and search that are rebuilt after every write (`scene_nodes`, `scene_links` and
`scene_nodes_fts`).

Every write takes the project's lock, applies the change to a fork, commits the log entry and the copies
in one transaction, and only then replaces the document in memory. A failed check or a storage error
leaves both memory and SQLite unchanged.

Cursors, selections and strokes still being drawn are sent live and never stored.

## Older whiteboards and journals

Their rows are imported into the scene and never modified. The first import uses a fixed Loro peer when
the project was never shared, so it can be repeated with the same result. If two computers import the
same rows, the copies collapse by `legacy_id`. Server start imports rows added since.

## Pages and units

- One world unit is one pixel at 100% zoom, at 96 dpi. PDF points convert at 96/72.
- A notebook is a `NotebookDoc` whose ordered children are pages. A page is a `SpatialCanvas` whose
  `template` is `blank`, `ruled`, `grid`, `dotted` or `doc`; the default size is 816 by 1056.
- A page's vertical position follows from the page order and is not stored. Its children use coordinates
  relative to the page.
- The pages of one PDF stay together.
- Rectangles and ellipses are `VectorPath` nodes with a `shape` value.

## Ink format

One `InkStroke` node per stroke. Changing this format needs a data migration.

| Field | Meaning |
| --- | --- |
| `v` | Format version, `1`. Readers skip strokes with another version. |
| `x`, `y`, `w`, `h` | The stroke's box on the page when it was saved. Server and MCP readers use it. |
| `points` | `[dx, dy, pressure, ...]`, relative to the box corner. At most 4,096 points. |
| `stroke_width`, `color`, `tool` | Base width, `#rrggbb`, and `pen` or `highlighter`. |
| `anchor`, `ax`, `ay` | On `doc` pages: the text block the stroke belongs to, and its offset from that block's top-left corner. |

- An anchored stroke moves with its text block. If the block is gone, the stroke is drawn at its saved
  position. The saved box is not updated when the block moves.
- A page can have several `InkLayer` nodes, for example when two people draw at once. Readers combine
  them all.
- Points are stored as plain JSON rather than packed bytes, so that SQL and MCP readers can inspect them.
- Live previews are sent at most once every 16 ms, because the server drops frames above 120 per second.
