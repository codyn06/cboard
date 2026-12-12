# M3B: Unified Notes and the UI Design Tool (2026-12-09)

Status: **recorded owner decision** (2026-12-09). Builds on
[unified-rust-scene-graph-2026-12-08.md](unified-rust-scene-graph-2026-12-08.md). Settles the
open decisions of the M3B tracking issue
([#273](https://github.com/codyn06/cboard/issues/273)). The first implementation is
[#283](https://github.com/codyn06/cboard/issues/283).

## Decision

| # | Question | Owner answer | Consequence |
| --- | --- | --- | --- |
| 1 | Date-indexed journal stream | **Dropped.** | Replaced by two `/next` workspaces (rows 2 and 3). Legacy journal tables, migrations and `apps/web` routes are kept as they are. `JournalDay`, `JournalEntry` and legacy-imported canvases are hidden in `/next` (S7). |
| 2 | Notes workspace | **Unified Notes:** handwriting, typed docs and imported PDFs in one notebook. | A notebook is a `NotebookDoc` whose ordered children are pages (S2). |
| 3 | Design workspace | **UI Design Tool**, a separate `/next` workspace ([#286](https://github.com/codyn06/cboard/issues/286)). | It shares the scene document. Shapes are `VectorPath` with meta `shape` (S5). |
| 4 | PDF renderer | **hayro 0.10 on the server**, behind the `cboard-server` `pdf` feature ([#285](https://github.com/codyn06/cboard/issues/285)). | Not pdf.js or pdfium-wasm. hayro never enters the `cboard-web` WASM bundle or the `cboard` CLI. |
| 5 | Ink smoothing | **Catmull-Rom** curves, with **Ramer–Douglas–Peucker** decimation at pen-up ([#284](https://github.com/codyn06/cboard/issues/284)). | Live strokes stream as ephemeral frames; only the decimated stroke is committed. |
| 6 | Journal day boundary | **No longer applies** (row 1). | — |
| 7 | Citations in notes text | **`[[cite:<id>]]` tokens**, rendered as chips like `[[wikilink:<id>]]`. | The `scene_links` projection is built from text tokens, so a citation needs no mark-to-link projection. A `cite` mark is still accepted as formatting. |

### Scene rules (S1–S7)

- **S1, units:** 1 world unit = 1 CSS px at 100% zoom. PDF points convert at `pt × 96/72`.
- **S2, page model:** a page is a `SpatialCanvas` with meta `template` set to `blank`, `ruled`,
  `grid` or `doc`, plus `w` and `h` (default 816×1056). The core rejects any other template
  value. A page's y position comes from layout (index order plus a 32 px gap) and is not stored.
  Children use page-local coordinates.
  - `doc` pages hold flowing `RichBlock`s (paragraph, heading, list) at a fixed content width,
    and grow to fit.
  - The other templates hold free-placed text boxes with `x`, `y` and `w`.
- **S3:** the pages of one `PdfDocument` stay together in the stream.
- **S4, block-anchored ink:** an `InkStroke` on a `doc` page stores `anchor` (a `RichBlock` id)
  and points relative to that block. Ink then moves with its paragraph when text reflows.
  Without an anchor, points are page-local.
- **S5:** rectangles and ellipses are `VectorPath`s with meta `shape`. There are no new
  `SceneNodeKind` variants.
- **S6:** text carets reuse the presence frames: `Selection` carries the block id and `Cursor`
  the world caret. They are never persisted, and remote carets fade 5 s after their last frame.
- **S7:** journal nodes and legacy-imported canvases are hidden in `/next`.

### Thin client (D3) and lightweight build

- `/next` reads scene projection rows over HTTP and writes through `SceneStore::write_ops`.
  Live frames use `/ws/scene/:id`.
- The WASM bundle contains no `loro`, `rusqlite`, `tokio` or `hayro`
  (`cargo tree -p cboard-web --target wasm32-unknown-unknown`). The CLI does not depend on
  `cboard-canvas`, `cboard-web` or hayro.
- The scene read route returns each text node's rich-text delta (`richtext`), so the client
  never decodes Loro.
- Editor positions are Unicode scalar offsets, as in `SceneOp`. Browser selections are UTF-16;
  `cboard_core::text` converts between the two.
- A refetch never re-renders the focused block or a block with unsent or in-flight ops. Those
  blocks are reconciled after their batch is flushed.
- The local WASM size is measured without `wasm-opt -Oz`; binaryen is not installed.

## Context: post-M3A fixes on the same day

- [#290](https://github.com/codyn06/cboard/issues/290): the cboard-connect kit drops its npm-era
  references. The drift check compares the binary version with GitHub `releases/latest`
  (`v<semver>` tags only), and fails silently and fast when offline.
- [#294](https://github.com/codyn06/cboard/issues/294): a relay import that changed the scene
  sends open `/ws/scene` tabs the `changed` hint, and nothing else.
- [#293](https://github.com/codyn06/cboard/issues/293): desktop update checks move to Rust, with
  a tray label instead of `tauri-plugin-notification`. The release adds an
  `x86_64-apple-darwin` build.

## Not decided here

- Mobile IME and `beforeinput` behaviour on a tablet; checked by hand before #283 closes.
- Ink pressure curves and the UI Design Tool's layout model.
