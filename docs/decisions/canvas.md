> **Status update (2026-12-08): superseded for new work** by the unified Rust scene graph + Leptos (`/next`). See `unified-rust-scene-graph-2026-12-08.md`.

> **Status update (2026-11-02): D5 reversed to A** (Excalidraw 0.18.1 with custom WebSocket sync) by the owner. See `product-redefinition-2026-11-02.md` and `../research/canvas-and-collaboration.md`. The rest of this page is historical Phase 0 evidence and is unchanged.

# D5 canvas framework: A vs B prototype comparison (checkpoint 3)

Status: **D5 = B (custom hybrid board), selected by the user on 2026-10-27. The user
accepted the Phase 0 foundations/prototype gate as satisfied for B on 2026-10-27.**
This acceptance is scoped to Phase 0, not product readiness. This page records what two throwaway
prototypes showed, with measurements and the limits of that evidence. The Excalidraw
prototype stays in the repo as a comparison artifact only.

Latest closeout (2026-10-27): [results and evidence](evidence/d5-closeout-2026-10-27-run05-final/closeout.md).
Normal integration setup now validates pre-provisioned roles; isolated-cluster tests
passed 119 integration +15 unit. Run04 browser passed all 94; run05 passed 93 with
one dense Excalidraw active-save failure (149.1 ms >100 ms). Navigation interference
and backpressure test dispatch overhead have fixes; both complete runs exited
normally. All failures/reruns are retained separately. Historical passing tables
below do not supersede the latest automated performance failure. The user explicitly
accepted Excalidraw's 149.1 ms failure as a limitation of the unselected comparison
prototype; the 100 ms threshold and failed result remain unchanged. Custom-board
passed all 51 tests. No further Excalidraw optimization is required for Phase 0.
Real-device input, IME, cross-browser behavior, HTTPS trust and consistent dense-board
frame timing remain outstanding validation, not demonstrated capabilities.

**Scope (user decision, 2026-10-26): tldraw is excluded.** Options:

- **A. Excalidraw** 0.18.1 (MIT per package metadata) with ink-core providing all ink.
- **B. Custom hybrid board** (DOM nodes + SVG connectors + canvas ink layer, no framework)
  with ink-core providing all ink.

Environment (from original run `d5-perf-2026-10-27`, identical in all four files): Windows 11 Home
10.0.26300 (`win32 10.0.26300`), Intel Core Ultra 7 255HX, 20 cores, 31 GB, chromium
156.0.8078.4 headless, viewport 1280x800, DPR 1.

## Decision (user, 2026-10-27)

**D5 = B, custom hybrid board**, selected by the user (select-by-user; this is no longer a
recommendation). Tradeoff accepted: stronger ink ownership (ink is a locked layer the
board has no command to edit, INV-2) and measured performance, versus greater product
implementation cost (all of WB-05, 10, 11, 13 UI, Yjs and cross-browser work is ours).

- **B** owns the INV-2 boundary natively and showed better measured frame times, but is
  not shown to hold 60 fps on a dense board (see Performance).
- **A (Excalidraw)** is cheaper for generic whiteboard features but needs a reconciliation
  layer to enforce INV-2, shows dense-board frame-time problems, and carries 11
  transitive npm advisories (8 unique GHSAs; reachability partly unknown). It remains a
  comparison artifact; it is not the chosen path.

## What was built

Both prototypes share `prototypes/ink-core`, which owns the whole ink contract: capture,
local chunk persistence, crash recovery, save-status, fault injection and the cleanup
layers. The framework only renders.

- `InputController` (`ink-core/src/capture.ts`) owns pointer input on the board root
  (`surface`). It listens on the window in the capture phase, so an owned pointer is
  claimed on its first pointerdown ahead of framework listeners, with no overlay CSS
  toggling. A pen on the surface always inks; touch and mouse ink only in draw mode. While
  a stroke is active the camera is frozen (other pointers, wheel, keys and gesturestart are
  swallowed), and a second touch interrupts a touch stroke and hands both pointers to a
  pinch handler. It reads coalesced points and sends predicted points to a transient
  overlay canvas (WB-01, WB-03). That overlay canvas has `pointer-events: none` in both
  prototypes (A: `excalidraw/src/styles.css` `.overlay`; B: `.layer` in
  `custom-board/src/styles.css`); it draws only and receives no input.
- `StrokeRecorder` flushes immutable chunks to IndexedDB (50 ms target, 100 ms contract
  bound, WB-04). On load, open strokes are sealed `interrupted`.
- Recognition candidate, fitted rectangle and active layer live in `CleanupSession`, never
  in the stroke (WB-06, INV-2).
- **A** (`prototypes/excalidraw/src`): stored strokes projected into Excalidraw as locked,
  derived freedraw elements via `updateScene` with `CaptureUpdateAction.NEVER`; reference
  cards built from native rectangle + bound text elements.
- **B** (`prototypes/custom-board/src`): scene model (frame, card, text,
  connector), fixed layer order, spatial grid for culling, chronological presentation
  undo stack, DOM text editor with IME handling, keyboard navigation in reading order,
  pinch/wheel camera.

## Evidence and verification status

Historical verification before the latest Excalidraw reconciliation changes on 2026-10-27
(the recorded session used explicit test ports `CBOARD_PORT_A=5284`,
`CBOARD_PORT_B=5285`; configured defaults are 5274 and 5275). These results do not
validate later reconciliation changes:

| Check | Result |
| --- | --- |
| `npm run format:check` | Clean |
| `npm run lint` | Clean |
| `npm run typecheck` | Clean |
| `npm test` | 8 files, 123 tests pass (unit 15 + integration 108) |
| `playwright --list` | 92 tests: excalidraw 41, custom-board 51 |
| `npm run test:browser` | 92 passed (excalidraw 41, custom-board 51) |

The 92 split per project: shared contracts run against both (ink-contract 9, input-contract 9,
idb-contract 7, perf-cases 2 = 27 each); plus `excalidraw.spec.ts` 14 and
`custom-board.spec.ts` 24.

Historical production builds (before the latest reconciliation changes):

- **B** `prototypes/custom-board/dist`: JS 66.29 kB raw / 22.10 kB gzip; CSS 1.99 kB / 0.84 kB.
  An earlier build leaked `failAppends` (an ungated fault wrapper in `main.ts`); fixed by gating on
  `import.meta.env.DEV`. Rebuilt and grepped on 2026-10-27: no test-hook or fault names in `dist`.
- **A** `prototypes/excalidraw/dist`: ~26 MB total directory (169 files in `assets/`,
  plus Excalidraw's `dist/prod` copied in as `publicDir` for fonts). Main chunks, raw / gzip:

  | File | Raw | Gzip |
  | --- | --- | --- |
  | `assets/chunk-EIO257PC-*.js` | 1,820,997 B | 741,597 B |
  | `assets/index-*.js` | 1,361,230 B | 426,335 B |
  | `assets/chunk-FOHPRMQF-*.js` | 662,081 B | 142,204 B |
  | `assets/cytoscape.esm-*.js` (lazy, Mermaid path) | 434,711 B | 136,295 B |
  | `assets/index-*.css` | 142,538 B | 22,514 B |

**Everything above used synthetic Chromium PointerEvents only.** No real pen, touch
hardware or manual on-device observation was recorded. Chromium honors `coalescedEvents` and
`predictedEvents` init lists on synthetic events; synthetic coalesced samples share one
dispatch timestamp, so per-sample timing is not real.

### Backpressure test (custom-board)

custom-board has browser test `BACKPRESSURE_midstroke`: synthetic PointerEvents, about
50,000 accepted points. It asserts accepted vs attempted counts, that the interrupted
terminal record stays queued while writes fail, and that it is durable after Retry. The
status text is "Capture paused: too much unsaved ink." Not covered: backpressure with
some chunks already durable; real pen hardware. (The earlier unit test remains.)

### Unverified

- Real pens and devices (Windows Ink, Apple Pencil/Safari, Android stylus), real coalescing
  rates, pressure/tilt reporting, latency under real hardware.
- Hardware palm rejection; touch-cancel during a real pinch (only synthetic handover tested).
- Real IME (B has a synthetic composition test only; A none).
- Safari and Firefox.
- Device HTTPS trust: custom-board HTTPS was never tested (A's self-signed cert verified
  locally only); `getCoalescedEvents` requires a secure context.
- Frame-move/transform parity of A (frame-move-with-children, resize, rotate) vs B.
- Yjs sync in either prototype (COL-03, T20).
- Accessibility beyond B's keyboard navigation (WB-13); A not assessed.
- katex advisory reachability (unknown).
- Real-hardware input latency: `input_to_frame_proxy_ms` is a proxy only.

Also noted: custom-board `dist` was grepped on 2026-10-27 and is clean of test-hook and
fault names (66.29 kB JS / 22.10 kB gzip).

## Performance (WB-02, WB-04, WB-12)

Scenario: 2,000 seeded objects (1,000 strokes + 1,000 objects). "Offscreen" = the objects
are outside the viewport; "dense" = they are in view. Evidence run ID:
`d5-perf-2026-10-27` (historical, before the latest reconciliation changes). Source:
`docs/decisions/evidence/d5-perf-2026-10-27/{excalidraw,custom-board}-{offscreen,dense}.json`,
copied from `test-results/perf/` (gitignored, replaced by later runs). Historical full browser
run window 2026-10-27T02:05:46 to 02:09:41 (-04:00); files copied 02:09:46. Every number
below is taken from those four files. All four performance tables below use this run ID;
they do not validate newer reconciliation code.

**Caveats.** Single host, single run per cell, headless Chromium, DPR 1, synthetic
PointerEvents. Sample sizes: 240 camera frames; 8 incremental and 9 to 11 full-refresh
saves; 40 and 30 samples for the two input-proxy entries. Run-to-run variance is large:
Excalidraw dense incremental max was seen at 96.0, 99.8, 110.8, 125 and 75.1 ms across
runs, and B's dense incremental at 78.2 and 88.8 ms, so the 100 ms requirement is not
robustly demonstrated for either option.

### Camera frame intervals, 240 frames (WB-12: 60 fps target, 16.7 ms)

| Scenario | A p50 | A p95 | A max | A long frames | B p50 | B p95 | B max | B long frames |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Offscreen | 16.7 | 33.4 | 150.0 | 28/240 | 16.7 | 16.7 | 16.8 | 0/240 |
| Dense | 233.3 | 550.0 | 750.0 | 239/240 | 16.7 | 33.4 | 33.5 | 101/240 |

A at 2,000 dense objects does not meet WB-12 (p50 about 14 times the frame budget). B on
the dense board has p50 16.7 ms and p95 33.4 ms with 101 of 240 frames long:
**consistent 60 fps on a dense board is NOT demonstrated for B.** B holds 60 fps offscreen.

### Incremental active-path durable save, ms (WB-04: 100 ms crash-loss bound)

n = 8 per cell; max shown (equals p95 at this n).

| Scenario | A max | B max |
| --- | --- | --- |
| Offscreen | 76.4 | 54.4 |
| Dense | 75.1 | 88.8 |

Both are one run each; see the variance caveat above. `buffer_wait_ms` (max about 52 to
72) dominates; store write mean is 1.8 to 10.1 ms. Incremental refresh read is 0.6 to
0.8 ms p50 in all cells.

### Full-refresh baseline (slow path, separate and not asserted against any requirement), durable save max, ms

n = 9 to 11 per cell.

| Scenario | A | B |
| --- | --- | --- |
| Offscreen | 803.1 | 917.3 |
| Dense | 1,506.4 | 1,149.9 |

This is the re-read-everything path, kept as a baseline only.

### Input-to-frame (PROXY)

`input_to_frame_proxy_ms` is a proxy measured from synthetic events to the next frame in
the page, **not** real pen-to-photon latency. The JSON holds two entries per file (n = 40
and 30), taken by `perf-cases.ts` as the last two strokes in the pen log
(`log.strokes.slice(-2)`). Entry 1 / 2 is the array order in the JSON; the mapping to
drawing order is established by the current source: `perf-cases.ts` awaits
`phase("full", "rectangle-pen")` and then `phase("incremental", "letter-O-pen")`;
`PenTestLog.stroke` appends records in completion order, and both prototypes wire
`onStroke` to it. Entry 1 is the full-refresh rectangle (40 moves); entry 2 is the
incremental letter O (30 moves). This identifies record order, not hardware latency
or proof that every frame callback belongs to only that stroke. Historical run
`d5-perf-2026-10-27`, p95 in ms:

| Scenario | A entry 1 / 2 | B entry 1 / 2 |
| --- | --- | --- |
| Offscreen | 19.7 / 20.7 | 9.2 / 10.2 |
| Dense | 27.7 / 78.3 | 13.2 / 11.1 |

### Storage-outage limitation

During a storage outage the in-memory buffer cannot meet the 100 ms crash-loss bound
(WB-04); the save-status view reports `unsaved`, and the recorder interrupts the active
stroke at a point budget (unit and synthetic browser backpressure tests). This is an ink-core property, identical for
A and B.

## Ink fidelity

### Stored-point fidelity (raw points kept) (WB-02, INV-2, T1)

- Original points live only in ink-core's append-only chunk store and reload exactly.
  Rendered-vs-stored comparison (T2): 121/121 points, max deviation 0, in both.
- A: Excalidraw freedraw keeps every point exactly through `updateScene`
  (element-relative), but has no timestamps or tilt, so it can never be the stored original.
- B: no framework ink model; the canvas layer draws paths from the stored points.
- Pressure is stored as reported, including constant `0.5`; `pressure_reported` is derived
  from stored points. `PointerEvent.pressure` is a float32 (0.52 arrives as 0.5199999809265137).
- A pen reporting tilt 0/0 cannot be told from "tilt not reported" (known gap).

### Rendered pressure/width fidelity (display only)

- A: when `pressure_reported` is true, per-point pressures drive freedraw width; otherwise
  Excalidraw simulates pressure. Outlines are thick (`strokeWidth: 1` used).
- B: ink canvas draws a constant 2/zoom px round-cap path; **pressure does not affect
  rendered width yet** (a product cost, see below).
- Neither changes stored pressure; this is presentation only.

## Keeping original ink untouched (INV-2)

- **A.** Elements are locked and `CaptureUpdateAction.NEVER` keeps ink out of Excalidraw
  undo. Because Excalidraw has its own native freedraw tool, paste, file import and edit
  paths, A needs a **reconciliation layer**: tests cover freedraw by shortcut and toolbar
  creating no authoritative ink, pasted freedraw JSON blocked, file import unable to add
  or replace ink, and native edits of locked ink reverted. The latest tests also cover
  interior-point, pressure and style edits and healing native deletion. Those tests must
  be distinguished from the historical verification table above.
  Reconciliation repairs Excalidraw projections from a separate pristine projection;
  scene elements never write back into ink-core's immutable stored chunks (INV-2).
  When a comparison runs, it checks `isDeleted`, `locked`, `x`, `y`, `width`, `height`,
  `angle`, `type`, `strokeColor`, `backgroundColor`, `strokeWidth`, `opacity`, `fillStyle`,
  `strokeStyle`, `roughness`, `link`, `frameId`, plus serialized `roundness`, `groupIds`,
  `boundElements` and `customData`; freedraw additionally compares every point coordinate,
  every pressure and `simulatePressure`. IDs select entries rather than being compared.
  `index`, `version`, `versionNonce`, `seed`, `updated` and freedraw's
  `lastCommittedPoint` are excluded from direct comparison. Lists treat null as empty;
  serialized-object comparisons are not semantic normalization.
  An unchanged previously verified `version|versionNonce` skips all field comparison.
  Repair therefore relies on edits changing that stamp: a mutation preserving it can
  escape repair, and excluded-field changes are not detected directly. This is scoped
  projection repair, not unconditional comparison of every field or an authority boundary
  for stored ink. Unknown ink IDs and missing known projections are handled separately;
  foreign live freedraw is marked deleted. Every new Excalidraw path needs another audit.
  Native-drawn ink that bypasses ink-core is lost on reload unless disabled.
- **B.** Ink is a locked layer the board has no command to edit. Test:
  `INV2_ink_is_always_locked` (selecting a stroke never moves or alters it); undo is
  chronological over board commands and cleanup and never deletes chunks.

## Side-by-side

Implementation descriptions reflect the inspected working tree at HEAD `2a7ca4c` plus
uncommitted changes. Measured performance uses historical run `d5-perf-2026-10-27`;
bundle figures use the historical production builds above. Advisory conclusions use
the dated dependency review below. These evidence scopes are separate.

| Dimension | A. Excalidraw 0.18.1 | B. Custom hybrid |
| --- | --- | --- |
| Selection/transform | Native (multi-select, resize, rotate); parity with ink rules UNVERIFIED | Click, shift-toggle, marquee, drag-move, arrow-move tested; no resize/rotate in prototype |
| Frames (WB-05) | Native frame elements; frame-move-with-children not tested here | Own frames; `WB10_frame_move_moves_children_exactly_once`, drop-into-frame tested |
| Cards (WB-10) | Rectangle + bound text, `customData.ref` only; follow/pin/snapshot tested | DOM card, ref only, text a disposable display; same follow/pin/snapshot/invalid-ref tests |
| Connectors (WB-09) | Native bound arrows; `WB09_bound_connector_follows_card_move_and_stays_visual`; no FormalizeConnector UI in either | Own SVG connectors; `WB09_connector_follows_endpoints_and_stays_visual` |
| Text/sticky (WB-05) | Native, rich; IME not tested | Basic text node + DOM editor, Enter/Escape, one undo step, synthetic IME composition test; no sticky/shape tools |
| Locking (WB-11) | Native lock flag; projection repair for compared fields subject to version-stamp fast path | `WB11_locked_nodes_refuse_move_and_edit` tested |
| Undo integration | Native history must be bypassed for ink (`NEVER`); two histories to reconcile | One chronological presentation stack, ink cleanup included; no second history |
| Yjs effort | Whole-element replace, version/versionNonce LWW; adapter between Excalidraw store and Yjs UNVERIFIED | Own scene model maps to Y.Map per node by design; UNVERIFIED, not built |
| Accessibility (WB-13) | UNVERIFIED (canvas-rendered, no reading order seen) | Tab/arrow reading order, Space select, labeled ink count per frame, keyboard camera: tested |
| Bundle size | ~26 MB dist; main JS 1.36 MB + 1.82 MB + 0.66 MB raw (426 + 742 + 142 kB gzip) | 66.29 kB JS / 22.10 kB gzip, 1.99 kB CSS |
| Dependency/advisory surface | ~30 runtime deps; 11 npm advisories (2 high), 8 unique GHSAs, none fixable by upgrade | None added beyond workspace packages |
| Effort to WB-01..WB-14 | Lower for WB-05; INV-2 reconciler and perf at density (WB-12) are the risk | Highest: all of WB-05, 10, 11, 13 UI is ours; dense-board 60 fps (WB-12) not demonstrated |

## Remaining product costs per option

**A. Excalidraw**
- Disable or route every native ink path (tool, paste, import, library, shortcuts) and keep
  the reconciler current on upgrades.
- Dense-board performance: needs culling or element-count limits; frame times not close
  to WB-12 at 2,000 objects.
- Pen routing between the window-level `InputController` and Excalidraw's own tools
  (Excalidraw's freedraw tool is reset to selection); draw/navigate toggle becomes real
  input routing.
- Maintain local fonts, a pinned downgraded-or-prerelease path for advisories (no upgrade
  fixes them), and a 26 MB asset footprint.
- Typings workaround for `@excalidraw/math` unresolved `.d.ts` imports.
- Accessibility beyond canvas, Yjs adapter, license/provenance sign-off.

**B. Custom hybrid**
- Resize/rotate handles, sticky notes, basic shapes, richer text, copy/paste, alignment.
- Pressure-aware rendered width; ink eraser/lasso policy.
- FormalizeConnector form (WB-09) and routing/anchors for connectors.
- Full a11y, real-IME and cross-browser testing; Safari/Firefox paths.
- Yjs layer from scratch, awareness/cursors, locking semantics on the server.
- Ongoing ownership of all of the above (test-fault code is already gated out of the production build).

## Dependency and license record (A)

Dated 2026-10-26, scoped to `@excalidraw/excalidraw@0.18.1`; details in
`.agents/handoff/slice-d-findings.md`.

- **License.** package.json `"license": "MIT"`; the published tarball has **no LICENSE
  file and no `gitHead`**. The `v0.18.1` tag LICENSE (MIT, sha256 `1352d204...d8be`)
  exists upstream; provenance from tag to tarball is not proven. Bundled third-party code
  carries own banners (e.g. fonteditor-core); fonts shipped via `publicDir` are not
  license-checked; ~30 runtime deps are unreviewed. Questions for the user.
- **Advisories.** `npm audit`: 11 affected entries (2 low, 7 moderate, 2 high), 8 unique
  GHSAs: nanoid 4 (3 high, 1 moderate), lodash-es 3 (1 high, 2 moderate), katex 1 (low).
  All come through Excalidraw (nanoid 3.3.3 direct; mermaid-to-excalidraw chain lazy-loaded
  via Mermaid dialog and the paste handler). No advisory from dev tooling.
- **Reachability.** nanoid and lodash-es: unused feature path by call-site reading (rests
  on current call sites only). **katex: unknown** (a `renderToString` call is reachable via
  user Mermaid text; no prototype-pollution source found).
- **Fix.** None by upgrade: latest is 0.18.1; `next` still pins the same versions. npm's
  offered fix (0.17.6) is a downgrade whose bundled versions are unknown, so it is not
  evidence of a fix. Not applied.
- Prototype default UI leaves Mermaid/paste entry points enabled; the Excalidraw boundary test
  `INV2_paste_of_freedraw_json_is_blocked` covers paste of freedraw JSON (an `onPaste`
  filter on the Excalidraw component; the test dispatches a synthetic `ClipboardEvent` on
  `document`, with a rectangle paste as positive control). Not verified: a real OS
  clipboard paste, paste of other content types, and the Mermaid dialog entry point. No
  transparent element sits above the board in either prototype, so there is no overlay
  to block paste. The lazy chunk was not confirmed by build output
  analysis here (a `cytoscape` lazy chunk exists in the build).

## Future Yjs boundaries (not implemented)

Documentation only. No Yjs code exists in either prototype.

- Presentation state in a `Y.Map` per node, with z-order in a `Y.Array`.
- Local-origin transactions, so `UndoManager` `trackedOrigins` cover only the local user.
- Render caches (paths, DOM, spatial grid, card display text) are never synced.
- CRDT writes never incorporate semantics: no review state, evidence relationships or
  claims change through Yjs (INV-18, INV-27); semantic writes go through domain operations.
- Immutable ink syncs as content-addressed chunks via the operation service; Yjs holds
  only references (INV-2).
- The sync server authenticates every connection and validates before relaying; Yjs has
  no read-only peers (COL-03, T20).

## Excluded: tldraw (user scope decision, 2026-10-26)

Historical, from the earlier prototype (tldraw 5.5.2); not part of the A-vs-B choice.

- Contract tests 9/9 plus framework-specific 3/3 passed; rendered vs stored 121/121 points.
- Built-in draw shape is lossy for original ink: Float16-encoded deltas (max deviation
  0.0019 px), no timestamps or tilt; a custom shape holding raw points was needed.
- Runtime showed a watermark (`data-unlicensed="true"`, "Get a license for production")
  with a license-key/trial tooltip; package.json license "SEE LICENSE IN LICENSE.md".
  Terms were never read or interpreted.
- Prototype removed in commit `952b882`.

## Operation-service boundary and the 002 review-state guard

Semantic writes go only through the trusted operation service (domain operations with the
full precondition envelope); the board and its CRDT layer never write semantics. The
`002_review_status_guard.sql` DB guard is **consistency enforcement only**: it keeps
review state and its audit rows mutually consistent, but runtime credentials can still
forge a mutually consistent audit trail, so it is not an authorization control against a
compromised operation service. A stronger DB authorization design is a separate reviewed
change; no ad hoc privilege revocation is recommended here.

## Questions that were open before the decision

1. Are the Excalidraw license-provenance and advisory answers acceptable? (Moot for the
   chosen path; relevant only if A is revisited.)
2. Can real-device sessions (pen, iPad, Android stylus) run? Fidelity and latency on
   hardware are unmeasured and remain so.
3. B's larger build cost: accepted by the user's selection.
4. Must the 100 ms crash-loss bound hold during a storage outage? It cannot with a memory
   buffer alone; still open.
