# Manual pen test protocol (D5 evidence, Phase 0)

Status: **prepared, not yet run.** Every device or browser below that has not been run
is unverified. D5 = B was selected by the user on 2026-10-27. Results from this protocol add evidence
for that path; they do not change it by themselves.

## What this measures and what it does not

Both prototypes share ink-core's input controller, recorder and pen log, so one script
runs on B (custom board, the selected path, run first) and A (Excalidraw, comparison). For each stroke the log records:

- pointer type and end state (`completed`, `interrupted`, `refused`);
- pointermove events, confirmed samples, and how many came from `getCoalescedEvents`;
- predicted samples drawn (never stored);
- pressure: distinct values seen and whether they varied;
- tilt: whether the property was present, distinct values, and whether they varied;
- whether `altitudeAngle`/`azimuthAngle` were present;
- **input-to-frame proxy**: from the event `timeStamp` to the next
  `requestAnimationFrame` callback. This is a proxy, not photon latency.
- chunk save latency (capture to IndexedDB commit) and retry attempts;
- environment: user agent, `isSecureContext`, devicePixelRatio, screen size,
  `maxTouchPoints`, and which coalesced/predicted APIs exist.

How to read the results:

- **API availability, observed variation and hardware support are different things.**
  A property can be present yet constant. All-zero tilt or constant pressure 0.5 means
  "not observed", not "supported". An absent API (for example no `getPredictedEvents`)
  is a documented fallback. It is never a passing fidelity result.
- Palm rejection is judged by eye and from the log (touch strokes that should not
  exist). Synthetic browser tests do not cover it.

## Setup (once per machine)

1. On the dev machine: `npm install`, then `npx tsc -b`.
2. **Secure context.** Pointer features and IndexedDB behave as they will in production
   only in a secure context. `localhost` is secure on the dev machine itself. Other
   devices need HTTPS:
   - Supply your own certificate and key, issued for the dev machine's LAN host name
     or IP and **trusted by the test device** (install the issuing CA on the iPad,
     Android or Windows device using that OS's certificate-trust settings). The repo
     ships no certificate tooling, plugin or tunnel.
   - Ports come from `CBOARD_PORT_B` (custom-board, default 5275) and `CBOARD_PORT_A`
     (excalidraw, default 5274). Both dev servers use `strictPort`, so a busy port fails
     rather than moving. Start each prototype with the paths in the environment (Git
     Bash), B first:
     ```sh
     CBOARD_DEV_CERT=/path/cert.pem CBOARD_DEV_KEY=/path/key.pem npm run dev -w @cboard/proto-custom-board
     CBOARD_DEV_CERT=/path/cert.pem CBOARD_DEV_KEY=/path/key.pem npm run dev -w @cboard/proto-excalidraw
     ```
     With both cert variables set, Vite serves HTTPS on all interfaces (`host: true`).
     Without them it serves HTTP on localhost only. The configured defaults are 5275
     (B) and 5274 (A); this session's tests used explicit ports 5284 and 5285, which are
     not defaults. Custom-board HTTPS has never been tested.
   - On the device, open `https://<host>:$CBOARD_PORT_B/?pentest=1` (B) or
     `https://<host>:$CBOARD_PORT_A/?pentest=1` (A), substituting the actual port. The
     browser must show no certificate warning. Open the pen log export once and confirm
     `"secure_context": true`. On the dev machine itself, `http://localhost:<port>` is
     enough.
3. The pen log panel sits at the bottom left: stroke count, a notes field, **Export pen
   log (JSON)** and **Clear log**. The save status line is in the toolbar.
4. Before each prototype run, clear site data for the origin so earlier strokes don't
   mix in.

## Script per device (about 15 minutes; run on B, then on A)

Note the device, OS version, browser version and stylus model in the notes field before
starting. After each step, write the step number in the notes field.

| # | Step (time) | What to do | What to note by hand |
| --- | --- | --- | --- |
| 1 | Fast scribbles (2 min) | Ten fast zig-zag scribbles across the screen, then ten fast circles. | Visible corners or gaps? Does ink lag behind the tip? Do predicted (dashed blue) segments overshoot? |
| 2 | Handwriting (3 min) | Write "Which canvas framework?" twice at normal size, then once small (about 5 mm letters). | Legibility, dropped dots on i, start-of-stroke hooks, missing first or last segments. |
| 3 | Small face (1 min) | Draw a small face: two dot eyes, a nose, a curved mouth, about 3 cm across. | Dots captured? The face must stay as drawn (never auto-cleaned, T3). |
| 4 | Rectangle cleanup (2 min) | Draw a rough rectangle, then Recognize, Clean up (fit rectangle), Show original, Undo, Undo. | The original reappears exactly; nothing else moved. |
| 5 | Mid-stroke tab kill (2 min) | Start a long, slow stroke and, without lifting the pen, close the tab (or kill the browser from the app switcher). Reopen the same URL. | The partial stroke is back, sealed `interrupted`, identical up to the kill point (allow up to about 100 ms of loss). |
| 6 | Palm rest (3 min) | Rest the palm on the screen as when writing on paper, and write two lines. Then put a finger down mid-stroke and drag it. | No palm or finger ink; the camera does not move during a pen stroke; the pen stroke is complete. |
| 7 | Navigate mode (1 min) | Switch to navigate mode (A: "Excalidraw tools"; B: the navigate control). Draw with the pen, then pan with a finger or mouse. | The pen still inks through ink-core; finger or mouse navigates; nothing else inks. |
| 8 | Export (1 min) | Press Export pen log (JSON). Save the file as `<device>-<B|A>-<date>.json`. | The file exists and holds one record per stroke. |

Per-device notes:

- **Windows Ink** (Surface or a Wacom pen in Edge or Chrome): also try the barrel button
  and the eraser end, and note what happens (expected: no ink from the eraser end; not
  yet handled specifically).
- **iPad with Apple Pencil** (Safari): note whether Scribble or system gestures
  interfere. Note `altitudeAngle`/`azimuthAngle` availability and variation from the log.
- **Android stylus** (Chrome): note whether hover produces events. Note palm-rejection
  quality, which varies by device.

## What to send back

- The exported JSON files (one per device and prototype).
- The hand notes for each step, including anything that felt wrong even if the log
  looks fine.
- For any device or browser not available, write "not run". It stays unverified in
  docs/decisions/canvas.md.

## How results are read

- **Fidelity:** compare confirmed samples per move event, and coalesced versus own-event
  samples. Zero coalesced samples with the API present means the device delivered none.
- **Pressure/tilt:** use `observed_variation`, never `property_present`, as evidence of
  support.
- **Latency:** input-to-frame p50 and p95, labeled as a proxy.
- **Durability:** chunk save p95 should stay at or below 100 ms (WB-02). Any retries
  point to a storage problem worth reporting.
- **Crash loss:** step 5 is checked by eye: the reopened stroke must end where the kill
  happened.
