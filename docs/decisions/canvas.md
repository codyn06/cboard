# D5 canvas framework: prototype comparison (checkpoint 3)

Status: **D5 is open. The user chooses.** This page records what the two throwaway
prototypes showed. It gives trade-offs, not a decision.

**Scope (user decision, 2026-10-26): tldraw is excluded.** D5 options are now
A. Excalidraw with ink-core providing all ink, and B. a custom board on a minimal
renderer with ink-core providing all ink. The tldraw findings below are kept for
history and will move to an "Excluded" section with the A-vs-B rewrite.

## What was built

Both prototypes share `prototypes/ink-core`, which owns everything in the ink
contract: capture, local chunk persistence, crash recovery and the cleanup layers.
The framework only renders.

- A transparent capture layer sits above the framework canvas. `PointerCapture`
  reads coalesced points and sends predicted points to a transient overlay.
- `StrokeRecorder` flushes immutable chunks to IndexedDB every 50 ms (the contract
  bound is 100 ms).
- On load, open strokes are sealed `interrupted`.
- The recognition candidate, the fitted rectangle and the active layer live in
  `CleanupSession`, never in the stroke.
- Each adapter (`prototypes/tldraw`, `prototypes/excalidraw`) projects stored strokes
  into the framework as locked, derived shapes. It never writes ink back.

Both apps run the same fixtures and the same Playwright contract
(`tests/browser/ink-contract.ts`), plus framework-specific tests.

## Environment and the limits of this evidence

- OS: Windows 11 Home 10.0.26300.
- Browser: Playwright Chromium 156.0.8078.4 (headless).
- Input: **synthetic PointerEvents only.** No real pen, stylus or touch hardware was
  used, and no manual on-device observations were recorded.
- Chromium exposed `getCoalescedEvents` and `getPredictedEvents`, and it honored the
  `coalescedEvents` and `predictedEvents` init lists on synthetic events. Synthetic
  coalesced samples share one dispatch timestamp, so per-sample timing is not real.
- Synthetic tests prove the code path and the storage invariants. They do **not**
  prove hardware pen fidelity: real coalescing rates, pressure and tilt reporting,
  palm rejection, latency, or how each framework feels under a pen.
- Still to observe on real devices: a pen on Windows Ink, an iPad with Apple Pencil
  in Safari, Android Chrome with a stylus, and touch-cancel during a pinch.
- `PointerEvent.pressure` is an IDL `float`. Browsers report float32 values (0.52
  arrives as 0.5199999809265137), and the stored value is that reported value.

## Results

| Measure | tldraw 5.5.2 | Excalidraw 0.18.1 |
| --- | --- | --- |
| Shared contract tests | 9/9 pass | 9/9 pass |
| Framework-specific tests | 3/3 pass | 2/2 pass |
| Worst capture-to-commit, local chunk | 69.0 ms (slice run) | 67.8 ms (slice run) |
| Rendered original vs stored points (T2) | 121/121 points, max deviation 0 | 121/121 points, max deviation 0 |
| Fidelity of the built-in ink primitive | Draw shape: Float16 deltas, max deviation 0.0019 px, no timestamps or tilt | Freedraw: points kept exactly through `updateScene` (element-relative) |
| Adapter code (adapter, shape and app) | about 420 lines (adapter 135, custom shape 102, app 185) | about 350 lines (adapter 183, app 169) |

## Comparison

### Ink fidelity
- **tldraw.** Its built-in draw shape is lossy for original ink: Float16-encoded
  deltas, with no timestamps, tilt or chunk structure. The prototype therefore uses a
  custom shape that holds the raw points as JSON props, and that rendered exactly.
- **Excalidraw.** Freedraw elements kept every point exactly. When
  `pressure_reported` is true, real pressures drive width; otherwise Excalidraw
  simulates pressure. Freedraw keeps no timestamps or tilt either.
- **Both.** Neither framework's native ink model can be the stored original.

### Keeping original strokes untouched (INV-2)
- **tldraw.** Shapes are locked. Projections bypass tldraw history
  (`history: "ignore"`, with a lock override only for the projection itself). A test
  shows a tldraw update or delete on a locked ink shape is ignored, and that tldraw
  undo leaves ink alone. Lock and `meta` are ordinary record fields, not access
  control.
- **Excalidraw.** Elements are locked. `updateScene` uses `CaptureUpdateAction.NEVER`,
  so Excalidraw's undo cannot revert ink. The hidden layer is tombstoned with
  `isDeleted`. The package persists nothing itself, and a test shows no
  localStorage keys and only the ink-core database.
- **Both.** The original lives only in ink-core's append-only store. Reload rebuilds
  the framework view from it alone.

### Fit with Yjs sync (COL-03)
- **tldraw.** The store is flat JSON records with per-record diffs, which maps
  naturally to a Y.Map of records (or to tldraw's own sync). A shape's `props` is
  replaced as one value, so a growing stroke re-sends its whole point array unless
  ink is split into per-chunk records.
- **Excalidraw.** Elements are replaced whole and reconciled by
  `version`/`versionNonce`, with `isDeleted` tombstones: last writer wins per
  element. A growing freedraw array is re-sent in full, and there are no append-only
  semantics.
- **Both.** Original ink should sync as immutable chunks outside the framework model
  (for example its own Y.Array or the operation service), with framework elements
  derived locally. Deterministic IDs from the stroke ID let peers derive identical
  elements.

### Integration effort
- **tldraw.**
  - Needed a custom shape util, and a type augmentation to register it.
  - Every projection write needs `ignoreShapeLock` plus `history: "ignore"`.
  - Visibility goes through `getShapeVisibility`.
  - Needed the `vite/client` CSS types.
  - Locked shapes are hard to select, so actions target the latest stroke.
- **Excalidraw.**
  - The published `.d.ts` files import an unresolvable `@excalidraw/math`, so point
    types collapsed to error types and needed one cast boundary.
  - Each element (about 25 fields) is built by hand to avoid point normalization.
  - Fonts must be served locally (`EXCALIDRAW_ASSET_PATH`).
  - Freedraw outlines are thick (`strokeWidth: 1` used).
- **Both.**
  - A capture overlay hides the framework's own input, so each app has a
    draw/navigate mode toggle. A product would need real input routing, for example
    capture only for pen pointers.
  - Neither prototype exercised `vite build`, bundle size, or performance at 2,000
    objects (WB-12).
  - Navigate mode still lets the framework's own pen draw ink that bypasses ink-core and
    is lost on reload. A product must disable or route the native draw tools.
- **Known prototype gaps (invariant audit, no violations).**
  - WB-02 was measured only on a near-empty board. Each commit re-reads every stroke,
    so latency on a populated board is unmeasured.
  - IndexedDB overwrite/post-seal rejection and reload mid-transaction are not
    browser-tested.
  - Excalidraw has no counterpart to the tldraw native edit/undo test.
  - A pen reporting tilt 0/0 cannot be told from "tilt not reported".

### Licensing: questions for the user to verify
These are observations and questions only. The license terms themselves have not
been read or interpreted here.

- **tldraw**
  - Observed: the package.json license field reads "SEE LICENSE IN LICENSE.md". At
    runtime the canvas shows a watermark element (`data-unlicensed="true"`) with the
    text "Get a license for production", and its tooltip mentions a license key and
    a trial.
  - Upstream license: https://github.com/tldraw/tldraw/blob/main/LICENSE.md
  - Does cboard's intended use (self-hosted research workspace, internal or
    commercial) count as "production" under that license?
  - Is a license key required? What does it cost, and on what terms?
  - Is the watermark acceptable for any deployment stage?
- **Excalidraw**
  - Observed: the package.json license field reads "MIT". The published package
    contains no LICENSE file.
  - Upstream license: https://github.com/excalidraw/excalidraw/blob/master/LICENSE
  - Does the upstream license file match the package metadata?
  - Do bundled transitive dependencies carry other licenses that matter?
- **Excalidraw dependency health**
  - `npm audit` reports 11 advisories (2 high, in transitive `nanoid` copies) through
    `@excalidraw/excalidraw@0.18.1`. The only automated fix offered is a breaking
    downgrade to 0.17.6, which was not applied.
  - Is this acceptable for a prototype? Should it block selection?

## Open questions for the D5 decision
1. Which licensing answers above are acceptable?
2. Can real-device sessions (pen, iPad, Android stylus) be run before choosing?
   Fidelity and latency under real hardware are unmeasured.
3. Is a custom renderer (D5's third option) worth prototyping? Both frameworks end up
   as display layers over ink-core.
