# Unified ink layer for /next notebooks (#284)

*   **Author:** codyn06
*   **Status:** Proposed
*   **Date:** 2026-12-11

--------------------------------------------------------------------------------

## Overview

Notebooks in `/next` (built in #283, PR #298) hold text but no handwriting. This design adds a pen
and an eraser that work on every page template (`blank`, `ruled`, `grid`, `doc`). A stroke is
shown to other people while it is being drawn, then saved as one `InkStroke` scene node when the
pen lifts. On `doc` pages a stroke is attached to the paragraph it was drawn next to, so it moves
when text above it reflows.

The design fixes four things that later code and data will depend on, and that four rounds of
checklist review kept reopening:

1.  the exact metadata stored on an `InkStroke` node;
2.  how a stroke attached to a paragraph is placed on the page;
3.  how often live stroke frames may be sent, given the server's frame limit;
4.  what happens when a page has more than one `InkLayer`.

Branch `feat/m3b-unified-ink-layer`, based on `feat/m3b-unified-notes-core` (PR #298). Merge order:
#298, then this work. Part of #273; closes #284.

## The Problem

The scene model already has the node kinds (`InkLayer` under a page, `InkStroke` under an
`InkLayer`), a live-frame type (`LiveStrokeChunk`, at most 512 points) and a binary point codec in
`cboard-core`. Nothing uses them in `/next`. Several gaps make a quick implementation unsafe:

*   **No stroke format exists.** `SceneOp::Create` stores only a JSON `meta` map. Other readers
    already treat `meta.x/y/w/h` as a box on the page: the server's `?bbox=` filter
    (`routes/scene.rs:117-120`) and `cboard_canvas::bounds_from_meta`. If a stroke stores a box in
    any other coordinate space under those keys, every one of those readers places it wrong, without
    an error. Changing the format after strokes are saved needs a data migration.
*   **Paragraph-attached ink needs two positions.** On a `doc` page the paragraph's position changes
    as text is edited. The stroke must be placed from the paragraph's current position when drawn,
    while the stored page box keeps serving the server-side readers.
*   **The server limits frames per socket.** `/ws/scene/:id` allows 120 frames per second with a
    burst of 120 (`scene_ws.rs:50-55`). Frames over the limit are dropped. A socket that drops more than
    120 in one second is closed with code 4429. A pen reports at 120-240 Hz, and text-cursor frames
    share the same limit.
*   **A page can have several ink layers.** `scene.rs:107-111` does not limit `InkLayer` children to
    one per page. Two pen lifts before a refetch, or two people drawing at once, can each create one.
*   **Reads are capped.** The scene read returns at most 2000 rows (`routes/scene.rs:21`), and
    strokes, three levels deep, are the first rows cut. The notes view does not check `truncated`
    today.

## Goals

*   A pen stroke drawn on any page template is saved as exactly one `InkStroke` node, with at most
    4096 points after decimation (Ramer-Douglas-Peucker, tolerance 0.5 world px at zoom 1).
*   Every saved stroke's `meta.x/y/w/h` is the stroke's box in page-local coordinates when it was
    saved, the same convention as other page children. `bounds_from_meta` and MCP readers see where
    the stroke was drawn; `?bbox=` is meaningful for strokes together with `root=<page id>`.
*   On a `doc` page, a stroke drawn next to a paragraph moves with that paragraph when text above it
    changes height. If the paragraph is deleted, the stroke is drawn at its saved page position.
*   Another open client sees a stroke while it is being drawn. Drawing at the paced rate never gets
    the socket closed for exceeding the rate limit, and live frames never add rows to
    `project_crdt_oplog`. Previews can have gaps (sender or receiver drops); the saved stroke replaces
    the preview after the next refetch.
*   Pages with more than one `InkLayer` draw, and let you erase, the strokes of all their layers.
    Extra layers (two pen-ups before a refetch, or two people drawing) are expected and harmless.
*   The eraser removes whole strokes, never sends an id again after the server accepted it, and a
    stroke already erased by someone else does not cause other erasures to be lost.
*   All geometry (smoothing, decimation, pressure width, hit-testing, anchoring, frame pacing) is
    pure Rust in `cboard-canvas` or `cboard-web/src/notes.rs`, covered by native unit tests.
*   `cboard-web` wasm does not gain `loro`, `rusqlite`, `tokio` or `hayro`. `cboard-cli` does not gain
    `cboard-canvas` or `cboard-web` as normal dependencies.

## Non-Goals

*   No change to the `LiveStrokeChunk` wire format: live previews draw in a default style.
*   No new `SceneNodeKind` and no storage or migration change. Strokes use existing nodes and `meta`.
*   No zoom in the notes view: the decimation tolerance uses zoom 1 until zoom exists.
*   No per-page fetching for notebooks over 2000 scene rows. The view warns and limits editing instead.
*   No partial-stroke eraser, lasso, highlighter UI, colour picker, or undo.
*   No viewport culling or scroll-driven redraw: each page's ink canvas paints every stroke of that
    page on relayout and refetch, and scrolls natively. Culling is deferred (noted in the #284 PR).
*   No retry of a failed stroke save, no correction of stale boxes of anchored strokes, and no early
    layer creation at `pointerdown` (see Alternative G).
*   No polished tool UI: three plain buttons (text, pen, eraser). The outer shell is redone after #286.
*   Proving "no dropped samples at the device rate" on the owner's tablet is a manual check by the
    owner, not an automated test.

## Open Questions

*   None. Stroke meta format, anchor placement, frame pacing and layer choice are settled in the
    Technical Plan (Decisions 1-4).

## Technical Plan (Architecture)

### Components and data flow

```text
 pointer events (pen, coalesced)            other client
        |                                        ^
        v                                        |
 ink_web.rs (wasm, DOM only) --LiveStrokeChunk--> /ws/scene/:id --(hub relay, no oplog)--+
        |  paced by LiveSender (pure)                                                    
        | pen-up                                                                          
        v                                                                                 
 cboard-canvas::ink (pure): smooth -> decimate -> cap_points -> stroke box -> anchor     
        |                                                                                 
        v                                                                                 
 POST /v1/projects/:id/scene/ops  [Create InkLayer?, Create InkStroke{meta}]              
        |                                                                                 
        v                                                                                 
 SceneStore::write_ops -> scene rows + oplog -> "changed" hint -> refetch -> draw         
```

*   **`cboard-canvas/src/ink.rs` (pure, native-tested).** Centripetal Catmull-Rom smoothing, RDP
    decimation, `cap_points`, pressure to width, stroke box, hit-testing, whole-stroke eraser hits,
    anchor pick and placement, and the `LiveSender` frame pacer. No DOM and no storage, so it builds
    for wasm32 and is tested natively.
*   **`cboard-web/src/notes.rs` (pure).** Turning scene rows into per-page stroke lists
    (`strokes_of_page`, across every `InkLayer`), building the create and delete ops, filtering
    erasures (`still_present`), and parsing stroke meta.
*   **`cboard-web/src/ink_web.rs` (wasm only).** The overlay canvas for each page, pointer capture, the
    three-button tool toggle, sending frames and ops, and drawing. It only calls the pure modules.
*   **Server.** No production change and no new dependency. Server integration tests (files 9-10):
    stored stroke points round-trip, the 4096-point cap is stored intact, and live frames reach the
    other client without oplog rows. Decimation is covered by `cboard-canvas` unit tests.

### Decision 1: stroke meta format (locked)

One `InkStroke` node per stroke. `meta` keys:

| Key | Type | Meaning |
|---|---|---|
| `v` | int | Format version, `1`. Readers skip strokes with an unknown version. |
| `x`, `y`, `w`, `h` | number | **Always page-local.** The stroke's box when it was saved, widened by half the largest width. Read by `?bbox=`, `bounds_from_meta` and MCP. |
| `points` | number[] | Flat `[dx, dy, p, dx, dy, p, ...]`. `dx, dy` are relative to the stroke origin (see Decision 2), rounded to 0.01. `p` is pressure 0..1, rounded to 0.01. Length is a multiple of 3, at most 3 x 4096. |
| `stroke_width` | number | Base width in world px (1 world px = 1 CSS px at zoom 1). Not named `width`: `inspect_ui_frame` reads `meta.width/height` as node geometry. |
| `color` | string | `#rrggbb`. |
| `tool` | string | `"pen"` (only value in this work). |
| `anchor` | string? | `doc` pages only: id of the `RichBlock` the stroke is attached to. |
| `ax`, `ay` | number? | Present together with `anchor`: the stroke origin's offset from the anchor block (see Decision 2). |

*   The **stroke origin** is the stored box corner `(x, y)` at save time, for every stroke.
*   Points are stored relative to the stroke origin, not as page coordinates, so the same `points`
    serve anchored and unanchored strokes. The origin is page-local `(x, y)` when there is no
    anchor, or `anchor position now + (ax, ay)` when there is one.
*   The stored `x, y, w, h` box goes stale when an anchored stroke's paragraph moves. That is
    accepted: server-side readers see the place where the stroke was drawn. The notes view never
    uses the stored box for anchored strokes; it hit-tests with the box placed from the
    anchor's current position.
*   Readers check meta and skip a stroke when `points` is missing, has a length that is not a
    multiple of 3, or holds a value that is not finite. Bad data never panics the renderer.
*   The binary codec in `cboard_core::ink` is not used (Alternative A): it needs base64 in wasm,
    and SQL and MCP readers could not inspect it.

### Decision 2: anchored ink placement (locked; author decision 2026-12-11)

On `doc` pages blocks flow top to bottom at full page width inside a fixed padding (`DOC_PAD`),
and the page width never changes. Text edits move blocks **up and down** but not sideways.

*   **Choosing the anchor** (locked): the block whose vertical extent contains the stroke's first
    point; if none, the nearest block above it; if none, no anchor (page-local). Block extents come
    from the same page-relative box calculation as the anchor point below.
*   **Missing anchor at draw time** (locked): if the anchor block no longer exists, the stroke is
    drawn at its stored page-local `(x, y)`. This is a deliberate change from the #284 wording ("falls
    back to the page origin"), confirmed by the author on 2026-12-11. Read literally, that wording would
    pile every orphaned stroke at the page's top-left corner.
*   **Reference point** (author decision): the anchor block's **top-left corner**, in both x and
    y. `(ax, ay) = stroke origin − block top-left`, both page-local, recorded when the pen lifts. At
    draw time, `origin = block top-left now + (ax, ay)`.
*   **One measurement for x and y**: the block's top-left comes from a single page-relative box,
    `block.getBoundingClientRect() − page.getBoundingClientRect()` (the `.page` element, divided by
    zoom, which is 1 today). The same call gives the block's vertical extent used to choose the anchor.
    `offsetLeft`/`offsetTop` are not used: they are measured from the nearest positioned ancestor
    (`.flow`, with `DOC_PAD` padding), not from the page.
*   **Why both axes**: list indents, blockquotes or page-margin changes planned after #286 will move
    blocks sideways. Storing `ax` now means ink follows them without a `v: 2` format. Horizontal
    differences of under a pixel between browsers are not visible in ink.
*   The pure function `place_anchored(block_top_left, ax, ay) -> origin` and the anchor choice
    (`pick_anchor(blocks: &[(id, top, bottom)], first_y)`) live in `cboard-canvas::ink`. DOM reads
    stay in `ink_web.rs`.

### Decision 3: live-frame pacing (locked)

*   The server allows 120 frames per second per socket, burst 120, and drops the rest
    (`scene_ws.rs:50-55`). It closes the socket after more than 120 drops in one second.
*   `LiveSender` (pure) collects coalesced points and emits at most one `LiveStrokeChunk` per
    animation frame, and never sooner than 16 ms after the previous one: at most about 60 per
    second. A chunk holds at most `MAX_LIVE_POINTS` (512) points, and more points carry over to
    the next tick. `done: true` is sent at pen-up, `pointercancel` or `lostpointercapture`, carrying
    any points still held.
*   While the pen or eraser tool is active no block has focus, so no caret frames are sent. The
    drawing socket stays near 60 frames per second, half the limit. When a frame is dropped anyway,
    the preview has a gap and the saved stroke corrects it.
*   The receiving side keys previews by `(peer, stroke_id)` and draws them in the default width,
    tinted with the peer's caret colour (`LiveStrokeChunk` has no style fields). A preview is
    removed when a refetch after its `done` frame shows the saved stroke, or 5 s after its last
    frame.

### Decision 4: several ink layers per page (locked)

*   Reading: `strokes_of_page` collects the `InkStroke` children of **every** `InkLayer` on the
    page, ordered by layer position then stroke position. Drawing and erasing use that list.
*   Writing: a new stroke goes into the page's lowest-position `InkLayer` from the last read. With no
    known layer, the pen-up POST holds `{"op":"create","client_id":"layer","kind":"InkLayer",...}`
    plus `{"op":"create","kind":"InkStroke","parent":"$layer",...}` in one atomic batch. In-batch
    references use the `$` prefix (`cboard-core/src/scene.rs:207-208`).
*   Pen-ups are not queued. Two pen-ups before the refetch, or two clients drawing on an empty page,
    can create two layers; the reading rule above keeps that harmless.

### Eraser (round-4 finding [4])

*   Hit-testing runs on strokes already placed in page coordinates (anchors resolved). A stroke is
    hit when the eraser point is within `width / 2 + tolerance` of one of its segments.
*   A local `erased` set hides hit strokes at once and leaves them out of later hit-tests. One
    `Delete` batch is sent per eraser lift, holding only ids not already sent, so an id is never
    sent twice.
*   Deletes are all or nothing. On **any** failure (for example `NODE_NOT_FOUND` when someone else
    erased one first) the client refetches, keeps only the ids still present (`still_present`) and
    sends once more. A second failure shows "Erase not saved" and the ids leave `erased`. Ids also
    leave the `erased` set when a refetch shows them gone.

### Edit permission and truncated reads (round-4 finding [6], round-3 finding [2])

*   The pen and eraser are disabled when the notebook is not editable or is `stalled` (the #298 fix
    that stops edits after a failed replay). The server ignores live frames from view-only sockets
    anyway (`scene_ws.rs:280-302`).
*   When a scene read comes back with `truncated: true`, the pen and eraser are disabled, the tool
    returns to Text, and the status line says "Notebook too large for ink (over 2000 scene rows)".
    They are enabled again by the next read that is not truncated. At a few hundred strokes per page
    of handwriting the cap is reached after roughly 5-8 pages.

### Text tool isolation (review blocker B1)

*   In pen or eraser mode, `on_page_click` (`notes_web.rs:1080-1116`) returns early, and the ink
    overlay stops propagation of its `click` events (its `pointerdown` must reach the root
    listener that drives the pen, and its default is prevented). A pen tap never creates or
    focuses a text block.

### Pen-up save failure

*   Ink POSTs use `post_result`, a variant of `post()` whose continuation receives
    `Result<Value, String>` (today `post()` calls its continuation only on success). Existing
    `post()` callers are unchanged.
*   If the POST fails, the local stroke stays drawn and the status line says "Stroke not saved". It
    disappears at the next refetch. There is no automatic retry.
*   Each pen-up POST is followed by a refetch through `post_result`, but refetches already combine: while one
    is running, `refetch_then` sets `refetch_again` instead of starting another
    (`notes_web.rs:539-541`). Ink POSTs go through `post_result`, not the text `flush()`, so the #298
    `replaying` hold never blocks them. The #298 fetch-generation rule keeps their refetches from
    disturbing a text replay. (Recorded from spec review round 3, finding [7].)

## Alternatives Considered

### Alternative A: Binary `cboard_core::ink::encode` bytes, base64 in `meta`

*   **Pros**: About a third of the JSON size. The codec already exists and is tested, and it
    quantizes pressure and tilt.
*   **Cons**: wasm needs a base64 encoder (a new dependency or a hand-written one). SQL (`json_extract`),
    MCP tools and debugging can't read the stroke. The codec's own box and origin would duplicate
    `x/y/w/h`.
*   **Reason for Rejection**: Rejected by author: readable `meta` that existing `?bbox=` and
    `bounds_from_meta` readers understand is worth the size. The 4096-point cap bounds the cost, and the
    server test checks that a stroke at the cap is stored intact.

### Alternative B: Store points or the box relative to the anchor block under `x/y/w/h`

*   **Pros**: One coordinate space per stroke, and no separate `ax/ay`.
*   **Cons**: `?bbox=` (`routes/scene.rs:117-120`), `bounds_from_meta` and MCP readers treat `x/y/w/h` as
    page-local, so anchored strokes would be placed and culled in the wrong spot without an error.
    Fixing it after strokes exist needs a data migration.
*   **Reason for Rejection**: Rejected by author (round-3 and round-4 spec reviews): it breaks existing
    readers. Decision 1 keeps `x/y/w/h` page-local and puts the anchor offset in `ax/ay`.

### Alternative C: Measure the anchor offset vertically only (`ay`), or from the first-line baseline

*   **Pros**: Measuring y only matches today's `doc` layout (blocks move only up and down) with one
    DOM read. The baseline keeps ink aligned with the text if padding above it changes.
*   **Cons**: Measuring y only needs a `v: 2` format once indents, blockquotes or margin changes move
    blocks sideways. The baseline needs a text-range measurement at every draw, an empty-paragraph
    special case, and is sensitive to font loading.
*   **Reason for Rejection**: Rejected by author: the top-left corner on both axes (Decision 2) covers
    the sideways movement planned after #286 without a format change. Horizontal differences under a
    pixel are not visible in ink.

### Alternative D: Draw ink on the existing template background canvas

*   **Pros**: No extra canvas element per page.
*   **Cons**: That canvas sits below the editable text blocks, so pen input over text on `doc` pages
    never reaches it, and ink would be drawn under the text.
*   **Reason for Rejection**: Rejected by author: one overlay canvas per page, receiving pointer input
    only while the pen or eraser is active.

### Alternative E: Send a live frame on every `pointermove`, or raise the server frame limit

*   **Pros**: Previews have the lowest delay. Raising `FRAME_RATE` needs no client pacing.
*   **Cons**: A pen reports at 120-240 Hz, over the 120 frames/s limit (`scene_ws.rs:50-55`). Frames are
    dropped, and the socket is closed with 4429 after more than 120 drops in a second. Raising the
    limit weakens abuse protection for every client and changes the server, which this work avoids.
*   **Reason for Rejection**: Rejected by author: `LiveSender` sends at most one frame per animation
    frame (about 60 a second), and the server stays unchanged.

### Alternative F: Allow only one `InkLayer` per page on the server

*   **Pros**: One layer per page always, with simpler reading.
*   **Cons**: It needs a server-side check inside `SceneStore::write_ops` and a rule for what happens
    when a replicated remote import brings in a second layer. Two clients drawing at once would get a
    refused write instead of a harmless extra layer.
*   **Reason for Rejection**: Rejected by author: reading strokes from every layer (Decision 4) makes
    extra layers harmless without a server change.

### Alternative G: Out-of-scope review proposals (review 2026-12-11)

*   **Retry queue for failed strokes with a `sid` dedupe key**: adds a format key and client lifecycle
    state of the kind #298 needed four rounds to settle. A failed save shows "Stroke not saved".
*   **Create the layer at `pointerdown`**: superseded by unqueued layer creation (Decision 4).
*   **Correct stale anchored boxes with `SetMeta` during reads**: puts a write path in the read path,
    and clients with different layouts could overwrite each other. The goal text says the box records
    where the stroke was drawn instead.
*   **Reason for Rejection**: out of scope for #284.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

Branch `feat/m3b-unified-ink-layer` off the tip of `feat/m3b-unified-notes-core` after the #298 fixes.
All cargo commands run as `env -u CARGO_TARGET_DIR cargo …` (in-repo `./target`). New tests use
`tempfile::TempDir` (through `tests/common`).

### Target Files to Create/Modify

#### 1. `crates/cboard-canvas/src/ink.rs` (Create)

*   **Type / Scope**: Pure Rust library module with native unit tests.
*   **Proposed Changes** (signatures are illustrative; the names are fixed):
    *   `pub struct Sample { x: f64, y: f64, p: f32 }`: page-local input point.
    *   `pub fn smooth(samples: &[Sample], steps: usize) -> Vec<Sample>`: centripetal Catmull-Rom
        (alpha 0.5), with the first and last samples repeated as end controls so the polyline starts and
        ends exactly at the input endpoints. Coincident points are skipped (no divide by zero). Pressure
        is interpolated linearly.
    *   `pub fn epsilon(zoom: f64) -> f64`: `0.5 / zoom`; zoom that is not finite or not above 0 counts
        as 1.
    *   `pub fn decimate(samples: &[Sample], eps: f64) -> Vec<Sample>`: Ramer-Douglas-Peucker (iterative,
        no recursion depth risk); always keeps the endpoints.
    *   `pub const MAX_STROKE_POINTS: usize = 4096`;
        `pub fn cap_points(samples, eps) -> Vec<Sample>`: decimate with `eps`, doubling it until the
        result has at most 4096 points.
    *   `pub fn width_at(base: f64, p: f32) -> f64`: `base * (0.25 + 0.75 * clamp(p, 0, 1))`; NaN counts
        as 0. Each drawn segment uses `width_at(stroke_width, p)` of its end point (no width profile).
    *   `pub fn stroke_box(samples, base_width) -> Aabb`: widened by `width_at(base, max p) / 2`.
    *   `pub fn hit_stroke(samples, base_width, point, tol) -> bool`: the distance from the point to any
        segment is at most `width/2 + tol`. A single-point stroke is a disc. Checks the box first.
    *   `pub fn erase_hits<'a>(strokes: impl Iterator<Item = (&'a str, &'a [Sample], f64)>, point, tol)
        -> Vec<&'a str>`: the input strokes are already placed in page coordinates.
    *   `pub fn pick_anchor(blocks: &[(&str, f64, f64)], first_y: f64) -> Option<&str>`: `(id, top,
        bottom)` page-local. The block containing `first_y`, else the nearest block whose bottom is at or
        above it, else `None`.
    *   `pub fn place_anchored(block_top_left: Point, ax: f64, ay: f64) -> Point`.
    *   `pub struct LiveSender` with `push(&mut self, pts: &[Sample])`,
        `tick(&mut self, now_ms: f64) -> Option<(u32 /*seq*/, Vec<Sample>)>` (at most one result per 16 ms,
        each with at most `MAX_LIVE_POINTS`), and `finish(&mut self) -> Vec<(u32, Vec<Sample>, bool /*done*/)>`
        (the leftover points split into chunks, the last one marked `done`).
*   **Unit tests**: decimation lowers the point count and every removed point is within `eps` of the
    kept polyline; `smooth` keeps the first and last points; hit and miss at `width/2 + tol` plus or minus
    0.01; `width_at` clamps below 0, above 1 and NaN; `cap_points` returns at most 4096 for a 50 000-point
    zigzag; `pick_anchor` inside, between, above the first block and with no blocks;
    `place_anchored` after the block moves 100 px down and 20 px right; `erase_hits` on an anchored
    stroke after its block moved; `LiveSender` never returns twice within 16 ms, never more than 512
    points, `seq` counts up without gaps, and `finish` returns everything left with `done` on the last
    chunk.

#### 2. `crates/cboard-canvas/src/lib.rs` (Modify)

*   **Type / Scope**: Module export.
*   **Proposed Changes**: `pub mod ink;`. Existing culling (`SceneIndex`, `bounds_from_meta`) is unchanged.
    A unit test checks that `bounds_from_meta` on a stroke's meta (Decision 1) returns its page-local box.

#### 3. `crates/cboard-web/src/notes.rs` (Modify)

*   **Type / Scope**: Pure model code with native unit tests.
*   **Proposed Changes**:
    *   `pub struct Stroke { id, layer, anchor: Option<String>, ax, ay, x, y, w, h, width, color,
        samples: Vec<Sample> }` and `fn stroke_from_meta(id, layer, meta) -> Option<Stroke>`. It returns
        `None` for `v != 1`, a missing `points`, a length that is not a multiple of 3, or a value that is
        not finite.
    *   `Page` gets `strokes: Vec<Stroke>` and `layers: Vec<(String, usize)>` (id and position).
        `pages_of` fills them from the `InkLayer` and `InkStroke` rows under each page
        (`strokes_of_page`: every layer, by layer position then stroke position).
    *   `pub fn stroke_meta(samples_rel, box, stroke_width, color, anchor: Option<(&str, f64, f64)>)
        -> Map`, which writes Decision 1 exactly (0.01 rounding, `v: 1`, origin = box corner).
    *   `pub fn ink_create_ops(page, layer: Option<&str>, meta) -> Value`: with no layer, it builds
        `Create InkLayer {client_id: "layer"}` + `Create InkStroke {parent: "$layer"}`; otherwise only the stroke.
    *   `pub fn still_present(ids, pages) -> Vec<String>`.
*   **Unit tests**: two layers on one page, with the strokes of both collected in order; bad meta
    skipped; `stroke_meta` round-trips through `stroke_from_meta`; `ink_create_ops` with and without a
    layer (asserting the `"$layer"` reference); `still_present` drops ids that are gone.

#### 4. `crates/cboard-web/src/ink_web.rs` (Create)

*   **Type / Scope**: wasm-only DOM glue (`#[cfg(target_arch = "wasm32")]`), plain `web-sys`, no Leptos
    `<For>`/`<Show>`.
*   **Proposed Changes**:
    *   An overlay `<canvas class="ink">` in each page element, absolutely positioned over the page.
        On every relayout, the backing buffer is sized to the page's CSS size times
        `window.devicePixelRatio` (`canvas.width = round(css_w * dpr)`, same for height), the CSS size
        stays `css_w x css_h`, and the 2D context is reset with `setTransform(dpr, 0, 0, dpr, 0, 0)`. Strokes
        are drawn in CSS px and stay sharp on tablets and HiDPI screens. A change in `dpr` (moving to another
        screen, or browser zoom) is picked up on the next relayout.
        `pointer-events: none` and no `touch-action` in text mode. In pen or eraser mode it gets
        `pointer-events: auto; touch-action: none`, and blocks lose focus.
    *   A three-button toggle (Text, Pen, Eraser) in the existing notes toolbar. Pen and eraser are
        disabled while the notebook is not editable or is `stalled`.
    *   `pointerdown`: `setPointerCapture`, a new `stroke_id` (16 random bytes) and a new `LiveSender`.
        `pointermove`: read `getCoalescedEvents` through `js_sys::Reflect` (if missing, use the event
        itself), convert to page-local coordinates, push to the local stroke and `LiveSender`, and draw the
        new segment. A `requestAnimationFrame` loop (one per stroke) calls `tick` and sends
        `Ephemeral::LiveStroke` frames with points in world coordinates (page-local plus the page's
        `layout_pages` origin).
    *   `pointerup`: `finish`, send the remaining chunks, then `smooth` → `cap_points(epsilon(1.0))` →
        anchor (doc pages: `pick_anchor` over the block rectangles measured from the page's bounding
        rectangle, Decision 2) → `stroke_meta` → `ink_create_ops` → `post_result`. A failed POST shows
        "Stroke not saved".
    *   `pointercancel` and `lostpointercapture`: drop the local stroke and send a `done` chunk.
    *   Eraser: hit-test on pointer moves against strokes placed by `place_anchored`, add to `erased` and
        redraw. On pointer up, POST one `Delete` batch of ids not already sent. On any failure:
        refetch, `still_present`, send once more.
    *   The overlay stops propagation of `click` (review blocker B1). A second pointer while a stroke
        is drawn is ignored. Remote previews are capped at 64 strokes of at most 4096 points.
    *   Drawing: per page, draw every stroke (no viewport culling) as polylines with segment widths from
        `width_at(stroke_width, p)`, then draw remote previews. Previews are keyed by
        `(peer, stroke_id)`, in the default width tinted with the peer's caret colour, and dropped after a
        refetch that follows their `done` frame, or 5 s after their last chunk.

#### 5. `crates/cboard-web/src/notes_web.rs` (Modify)

*   **Type / Scope**: Integration of the ink module into the notes shell.
*   **Proposed Changes**: `State` gets the tool mode and the `erased` set. New `post_result` (continuation
    gets `Result<Value, String>`); `post()` is unchanged. `on_page_click` returns early unless the tool is
    Text. `on_frame` also decodes `Ephemeral::LiveStroke` and passes it to the preview map. The relayout
    sizes the ink canvases and redraws them. A `truncated` read disables the pen and eraser, returns the
    tool to Text, and shows "Notebook too large for ink (over 2000 scene rows)".

#### 6. `crates/cboard-web/src/lib.rs` (No change) and `index.html` (Modify)

*   `ink_web.rs` is a child module of `notes_web.rs` (`#[path = "ink_web.rs"] mod ink_web;`), so it
    reaches the shell's private `State` without widening its visibility; it is wasm-only through
    its parent. `index.html` gets the `.page .ink` overlay rule and the `.pages.tool-pen` /
    `.pages.tool-eraser` rules that switch on pointer input.

#### 7. `crates/cboard-web/Cargo.toml` (Modify)

*   **Type / Scope**: Build configuration.
*   **Proposed Changes**: no new crates. `DomRect`, `PointerEvent`, `CanvasRenderingContext2d` and
    `CssStyleDeclaration` are already enabled. `getCoalescedEvents` goes through `js_sys::Reflect`, so no
    extra feature is needed for it. A `web-sys` feature that turns out to be missing is added and named in
    the PR body.

#### 8. `crates/cboard-server/Cargo.toml` (No change)

*   No new dependency. The server tests build stroke meta by hand; decimation is tested in `cboard-canvas`.

#### 9. `crates/cboard-server/tests/notes_http.rs` (Modify)

*   **Type / Scope**: Server integration test.
*   **Proposed Changes**:
    *   `ink_stroke_points_round_trip`: POST `Create InkLayer` + `Create InkStroke {parent: "$layer"}`
        with hand-built meta (300 points) under a new notebook page, read the scene back, and assert
        `points` and `x/y/w/h` are unchanged.
    *   `ink_stroke_at_point_cap_round_trips`: a stroke of 4096 points is stored and read back intact. If
        the server refuses it, lower `MAX_STROKE_POINTS` to the largest size that passes and record the
        limit in this document.

#### 10. `crates/cboard-server/tests/ws_scene.rs` (Modify)

*   **Type / Scope**: WebSocket integration test.
*   **Proposed Changes**:
    *   `ws_scene_live_stroke_reaches_peer_without_oplog`: two members join. A sends a
        `LiveStrokeChunk` frame; B receives the same bytes. `SELECT count(*) FROM project_crdt_oplog`
        on `TestApp.db` (the same helper as `mcp_scene.rs:188`) is unchanged before and after.
    *   `ws_scene_paced_live_strokes_and_cursors_stay_open`: A sends live chunks every 16 ms with a
        Selection + Cursor pair every 100 ms for 5 s (past the 120-frame burst). A's socket is not
        closed; B receives the chunks in order, including the `done` one, and at least 90% of them
        (a lagging receiver may miss some, which the saved stroke covers).

### Verification Plan

*   **Compilation/Build**: `bash scripts/build-next.sh`; record the wasm raw and gzip size compared
    with the #298 tip (no `wasm-opt -Oz`). `[profile.wasm-release]` is unchanged.
*   **Unit Tests**: `cargo test -p cboard-canvas`, `cargo test -p cboard-web`.
*   **Integration**: `cargo test -p cboard-server --test notes_http --test ws_scene`, then
    `cargo test --workspace`.
*   **Static Analysis & Linting**: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets
    -- -D warnings`; `cargo clippy -p cboard-server --all-targets -- -D warnings`; `cargo clippy -p
    cboard-web --all-targets --target wasm32-unknown-unknown -- -D warnings`; `npm run format:check`.
*   **Dependency boundaries**: `cargo tree -p cboard-web --target wasm32-unknown-unknown` shows no
    `loro|rusqlite|tokio|hayro`; `cargo tree -p cboard-cli -e normal` shows no `cboard-canvas|cboard-web`.
*   **Test Coverage Requirement**: every public function in `ink.rs` and every new pure function in
    `notes.rs` has at least one unit test (listed above). No numeric coverage gate exists in this repo.
*   **Manual (owner)**: on the owner's tablet, a fast pen stroke shows no dropped samples. Two browser
    tabs: a live preview appears and is replaced by the saved stroke. A `doc` stroke moves with its
    paragraph when a line is added above. The eraser removes a stroke once. A pen tap on a page
    creates no text block.

--------------------------------------------------------------------------------

*Drafted with EGM*
