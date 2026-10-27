---
name: whiteboard-ink
description: cboard canvas, ink, and board sync rules. Use when working on the canvas, Pointer Events, stroke capture or storage, predicted or coalesced points, pressure, shape cleanup or recognition, cards, frames, connectors, locks, board rendering, or Yjs/CRDT sync and the sync server. Do not use for the canonical write path or agent jobs (see domain-contracts and agent-pipeline).
---

# Whiteboard and ink

Input capture comes first and owns the main thread. Recognition and cleanup are
optional, reversible layers on top of ink that is never altered.

D5 (canvas framework: Excalidraw or custom; tldraw excluded by the user) is **open**. Keep ink
capture, stroke storage, and cleanup layers framework-agnostic behind a thin
adapter until D5 is settled. Ask before committing to one.

## Input pipeline (research 375-391)

1. Set `touch-action: none` on the canvas element so pen and touch never scroll. (WB-01)
2. On `pointermove`, read `event.getCoalescedEvents()` and append every point in
   time order. Secure contexts only. Fall back to the event itself. (WB-01)
3. Draw `event.getPredictedEvents()` ahead of the stroke for latency only. Clear
   them on the next real event. **Never store predicted points.** (WB-03)
4. Pressure: store the raw value exactly as captured, including the constant `0.5`
   a device without pressure hardware reports. The sealed stroke's
   `pressure_reported` flag (derived from the stored points by `pressureReported`
   in `@cboard/contracts`) tells readers to ignore constant pressure. Store tilt,
   or altitude and azimuth, only when reported.
5. `pointercancel` (palm rejection, touch turned pan, device loss) ends the
   stroke as `interrupted`. Its coalesced and predicted lists are empty. Keep it
   and show it as drawn.
6. Use `pointerrawupdate` only if a measurement shows lower latency.
7. Keep recognition, inference, and sync work off the input path, in workers. (T24)

## Stroke storage (WB-02, WB-04, T1)

- Fields: stable canvas coordinates, per-point timestamps, pressure and tilt when
  real, pointer type, and `end_state` (`completed`, `interrupted`, or `abandoned`).
- Persist confirmed points locally in chunks of at most **100 ms**, so a killed
  tab loses at most the last 100 ms. On reload, an unfinished stroke appears as
  `interrupted`.
- Original points reload exactly. No code path rewrites, smooths, or simplifies
  stored points. (INV-2)

## Four-layer cleanup (WB-06, WB-07, T2, T3)

| Layer | Mutable? |
| --- | --- |
| Original ink | Never by automation |
| Recognition candidate (classifier and confidence) | Replaced by newer candidates |
| Fitted geometry (rectangle, ellipse, line, arrow only in MVP) | Regenerated on demand |
| Active presentation (which layer shows) | User choice |

- Cleanup is explicit, one undo step, and "Show original" restores the exact
  original points. Draw-and-hold cleanup is off by default (WB-08).
- Protected classes: handwriting, digits, letters (O and D especially), equations,
  faces, stick figures, and organic boundaries. If uncertain, leave the stroke as
  drawn. Bias every threshold toward "do nothing" (D12 leaning: conservative,
  opt-in).
- Test false positives **per category**, not as one overall accuracy number.
  T3 needs a handwritten O, D, 0, and a face all left untouched.

## Cards, frames, connectors

- A Card is a view of a canonical object: `view_of {id, mode: follow | pinned(revision)}`.
  Followed cards update when the object revises. Pinned cards show their revision.
  A card never holds the only copy of anything. (WB-10)
- A drawn connector is visual only. Turning it into an EvidenceRelationship is
  the explicit `FormalizeConnector` operation, which opens a form for type, scope,
  and explanation. (WB-09)
- Locked objects and frames cannot be moved by people or agents without
  unlocking. (WB-11)
- Auto placement stays in designated frames, never moves the camera, never covers
  ink or locked items, and caps cards per batch with one overflow summary card.
  (AI-18, T13, D15 open)
- Performance target: 60 fps pan and zoom at 2,000 objects with viewport culling. (WB-12)
- Every gesture needs a keyboard alternative and a declared reading order. (WB-13)

## Yjs sync and permissions (COL-03, T20; research 356-370)

- Yjs has no read-only peers. The sync server authenticates every connection,
  then enforces read or write **per document** before relaying.
- Read-only connections may send state-vector requests (sync step 1) only.
  Drop sync step 2 and update messages, judged by message type prefix. (T20)
- Partition documents along access boundaries. A restricted frame gets its own
  document. Hiding fields in the UI is not access control.
- Awareness and presence data is unauthenticated. Never use it to authorize,
  attribute, or lock anything.
- Semantic actions (accepting a finding, changing access, applying a proposal)
  never travel as CRDT updates. They go through domain operations.
- Compact long documents periodically and keep snapshots.

## Spec slices

```sh
.agents/skills/spec-navigator/scripts/spec-slice.sh prd:138-159       # WB-01..15
.agents/skills/spec-navigator/scripts/spec-slice.sh research:371-408  # input pipeline and cleanup
.agents/skills/spec-navigator/scripts/spec-slice.sh research:339-370  # local-first and Yjs
```
