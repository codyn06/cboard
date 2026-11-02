# Canvas foundation and real-time collaboration for the two whiteboards

Date: 2026-11-02. Status: research input for the owner's D5 reopening. Read-only research; no repository changes were made.

Label key:

- **Verified (source)**: read in a primary source or in the installed package during this session.
- **Repository observation**: read in this repo.
- **Recommendation**: a proposal, not a fact.
- **Assumption**: not verified; must be checked before relying on it.
- **Experiment**: a throwaway run (none were needed or run).

## 1. Summary and recommendation

1. **Switch the canvas to Excalidraw (`@excalidraw/excalidraw` 0.18.1, MIT) and confirm the D5 reversal with the owner.** B was chosen for (a) INV-2 ink ownership, (b) measured performance, (c) 11 transitive advisories in A. The product has since changed: it needs shapes, arrows, text, images, freehand and an agent-writable scene, which is Excalidraw's element model. Under B all of that, plus the sync layer, would be ours to build (Repository observation: canvas.md says WB-05/10/11/13 UI, Yjs and cross-browser work were "ours" under B). INV-2 survives in a narrower form (section 2.4). Performance and advisories are real costs and need explicit gates (sections 2.3 and 12).
2. **Collaboration stack: a small custom WebSocket service (`ws` 8.22.1, MIT) using Excalidraw's own element versioning (`version`/`versionNonce`) and a server-authoritative element table in PostgreSQL.** Do not adopt Yjs, Hocuspocus or y-excalidraw for the milestone (Recommendation). Reasons:
   - Excalidraw elements are replaced as whole objects, so a CRDT adds little for this data.
   - The per-element stale check, provenance, read-only enforcement, revocation and agent reads are all row-level operations in Postgres and awkward inside an opaque Y.Doc.
   - `y-excalidraw` is a single-maintainer binding, last published 2024-12-10, written against Excalidraw ^0.17.6, whose README lists "Add tests" as a todo.
   - Yjs remains a viable later swap if offline merge or collaborative rich text becomes a requirement.
3. **Canvas edits do not go through the operation service per edit.** Board creation, kind, permissions and one coarse audit receipt per agent request do; element traffic goes through a new board-sync module (section 8).
4. **Agent edits** follow the owner's rule: the agent sends the `(version, versionNonce)` it read for each element; the server rejects the edit when the stored pair differs and returns the current element. Human wins any exact-version tie. Provenance is stored server-side from the authenticated connection, never from the payload.
5. **Agent snapshots**: structured scene JSON plus a derived semantic digest from the server, and PNG/SVG rendered by a headless Chromium page that loads the same Excalidraw build. The repo already runs Playwright/Chromium. Client-provided snapshots are a fallback only.
6. **ink-core and packages/ink are not on the milestone path.** Keep them untouched. The one asset worth reconsidering later is crash-safe local journaling of in-progress pen strokes.

Confirm with the owner: the D5 reversal itself, the dense-board performance gate (Excalidraw failed it in this repo), the advisory plan, and the INV-2 reinterpretation. See section 13.

## 2. Repository assessment

### 2.1 Existing artifacts (Repository observation)

- `docs/decisions/canvas.md`: D5 = B chosen 2026-10-27. Prototype A (`prototypes/excalidraw`, 0.18.1) and prototype B (`prototypes/custom-board`, about 3,000 lines in 14 files, no framework). Both sit on `prototypes/ink-core` (capture, IndexedDB chunk journal, fault injection, crash recovery).
- `prototypes/excalidraw/src/adapter.ts` projects stored strokes into Excalidraw as `locked: true` derived freedraw elements via `updateScene` with `CaptureUpdateAction.NEVER`. It builds elements by hand with `version`, `versionNonce` (from `hashString`), `index: null`, `customData: {cboard: "derived-view", strokeId}`.
- The same file records that Excalidraw 0.18.1's published `.d.ts` imports `@excalidraw/math`, which is not a resolvable package, so branded point and angle types are cast at the boundary. Any production use inherits this type-quality defect.
- `apps/web/src/board` is a small 760x280 ink-only panel (`BoardPanel.tsx`, `board-ink.ts`). It creates one board per workspace via `CreateBoard` with a fixed idempotency key and syncs strokes over HTTP.
- `packages/operation-service`: append-only revisions with expected-revision preconditions (`revise(kind, id, expected, content)` throws CONFLICTED when the head moved), idempotency keys, Serializable transactions, Cedar authorization. `ops/board.ts` holds board operations.
- `packages/api` uses plain `node:http` (`server.ts`, `http.ts`, `guard.ts`, `session.ts`). No WebSocket code exists.
- Test infrastructure: Playwright specs in `tests/browser`, including an Excalidraw project (41 tests) and shared contract tests.

### 2.2 What the prototype showed about Excalidraw (Repository observation, canvas.md)

- It runs in React 19.3.1 and Vite 8; the prototype passed 41 browser tests. The package peers allow React ^17 || ^18 || ^19 (Verified, npm registry).
- Dense-board gate failure: incremental durable save 149.1 ms against the 100 ms bound in run05; camera frames on 2,000 dense objects had p50 233.3 ms, p95 550 ms, 239 of 240 frames long, versus B p50 16.7 ms.
- The workload was 1,000 ink strokes plus 1,000 objects, synthetic pointer events, headless Chromium on one machine.
- Build size: about 26 MB dist directory; main chunks 1.82 MB, 1.36 MB and 0.66 MB raw (741 kB, 426 kB, 142 kB gzip), plus a lazy Mermaid chunk. B was 66 kB JS.
- 11 transitive advisories (8 unique GHSAs: nanoid 4, lodash-es 3, katex 1), "none fixable by upgrade" at that time. Reachability partly unknown.

### 2.3 What changes the weighting

- The weights behind B assumed an ink-first product. The new product is an Excalidraw-like generic canvas with agent read/write. B today has frame, card, text and connector only. Shapes, bound arrows, images, selection and transform handles, grouping, a mobile toolbar, accessibility parity with a generic editor, and the whole sync layer would be new work.
- The dense-board performance failure is the main technical risk of switching. The test used 1,000 point-heavy freedraw strokes plus 1,000 objects. Typical diagram boards have hundreds of elements. Recommendation: agree explicit target sizes with the owner (for example 500 elements typical, 2,000 stress, with a cap on freedraw points) and re-measure on the real integrated component. Make it a milestone exit gate, not an assumption.
- Advisories: 0.18.1 was published 2026-04-20 and is still `latest` on 2026-11-02 (Verified, npm). The repository master branch is active (Verified, GitHub API: last push 2026-11-01, commits 2026-10-30 and 2026-10-31). So fixes may exist on master but are not released. Recommendation: re-run `npm audit` against current `latest` and consider npm `overrides` for nanoid, lodash-es and katex. Not re-run here (Assumption: advisory status unchanged since 2026-10-27).

### 2.4 INV-2 under Excalidraw

The PRD states WB-02 as "Original points reload exactly; no automation edits them (INV-2)" and the research doc says original ink is "Never by automation (INV-2)". `docs/invariants.md` is modified in the working tree, so the current wording may differ. This section reads INV-2 as "automation never alters a human's original ink".

- **Kept (Recommendation, enforceable on the server):** an agent write may never modify, move, restyle or delete a `freedraw` element whose author is human. The server rejects such agent operations by type and author, independent of version. The Excalidraw `locked` flag is not sufficient: it is client-side and humans can unlock.
- **Lost:** immutability of the point array against human edits. Excalidraw resizes freedraw by rescaling `points`, and users can erase. Under B, ink had no edit command at all.
- **Optional restoration (Recommendation):** if "original points reload exactly" must survive human resize, copy `points` and `pressures` into an append-only `board_ink_original` table on first persistence of a human freedraw element. This is small server code and does not need ink-core.
- **Can ink-core coexist?** Technically yes; the prototype adapter shows the pattern (strokes projected as derived elements). It needs a second source of truth and dual writes. The real value of ink-core is crash-safe local journaling of in-progress strokes (50 ms chunk flush, interrupted-stroke sealing). Recommendation: do not integrate in the milestone; revisit only if device tests show lost strokes on tab kill or network drop.
- **Pressure and pen:** the installed adapter writes `pressures` and `simulatePressure` on freedraw elements (Verified, installed package and repo adapter). Per-sample tilt and pointer type, which WB-02 asks for, are not fields of the element (Assumption on completeness of the element type).

## 3. Excalidraw facts (cited)

| Fact | Status and source |
|---|---|
| Latest npm version 0.18.1, published 2026-04-20; 0.18.0 on 2025-03-10; 0.17.6 on 2024-04-17. Stable cadence is roughly one release per year; `next`, `rc` and `preview` dist-tags exist. | Verified: https://registry.npmjs.org/@excalidraw/excalidraw |
| License MIT. Peer deps `react` and `react-dom` `^17.0.2 \|\| ^18.2.0 \|\| ^19.0.0`. 31 runtime dependencies. | Verified: same URL |
| Repository `excalidraw/excalidraw`: MIT, about 135k stars, about 3,460 open issues, last push 2026-11-01; commits on 2026-10-30/31. | Verified: https://api.github.com/repos/excalidraw/excalidraw |
| Element fields include `version`, `versionNonce`, `isDeleted`, `updated`, `index` (fractional), `locked`, `customData`, `groupIds`, `frameId`, `boundElements`. | Verified: installed `dist/types/excalidraw/element/types.d.ts` |
| Package exports `reconcileElements`, `restoreElements`, `convertToExcalidrawElements`, `exportToSvg`, `exportToBlob`, `serializeAsJSON`, `CaptureUpdateAction`, `getSceneVersion`, `hashElementsVersion`. | Verified: installed `dist/types/excalidraw/index.d.ts` |
| `excalidrawAPI`: `updateScene`, `getSceneElements`, `getSceneElementsIncludingDeleted`, `getAppState`, `addFiles`, `getFiles`, `resetScene`, `scrollToContent`, `setActiveTool`, `onChange`, `onPointerDown/Up`, `history.clear`. `updateScene` accepts `captureUpdate`: IMMEDIATELY, EVENTUALLY, NEVER (NEVER for remote updates and initialization). | Verified: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props/excalidraw-api |
| `convertToExcalidrawElements(skeleton, {regenerateIds})`: rectangle, ellipse, diamond, text, line, arrow, container `label`, arrow `start`/`end` bindings (new shape or existing `id`), frames with `children`, sticky notes. Documented as beta and subject to change. `regenerateIds` defaults to true. | Verified: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/excalidraw-element-skeleton |
| `reconcileElements(local, remote, localAppState)`: local wins if the element is being edited, resized or created locally, if `local.version > remote.version`, or if versions are equal and `local.versionNonce <= remote.versionNonce`; otherwise remote wins. Union by id, ordered by fractional index, invalid indices repaired. | Verified: https://raw.githubusercontent.com/excalidraw/excalidraw/master/packages/excalidraw/data/reconcile.ts |
| Export: `exportToSvg({elements, appState, exportPadding, metadata, files})`; `exportToBlob` adds `mimeType` and `quality` and uses canvas `toBlob`; the page says nothing about Node or fonts. | Verified: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/utils/export |
| Fonts load from a CDN by default; self-host by copying `dist/prod/fonts` and setting `window.EXCALIDRAW_ASSET_PATH`. The component fills its container, which needs non-zero size. | Verified: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/installation |
| excalidraw.com collaboration: "pseudo-P2P"; a relay forwards end-to-end encrypted messages and stores nothing; element-level granularity; highest `version` wins, lower `versionNonce` breaks ties; deletes are `isDeleted` tombstones; multiplayer undo/redo unsolved (undo stack cleared when a new peer update arrives); same-element concurrent edits may "jank". | Verified: https://plus.excalidraw.com/blog/building-excalidraw-p2p-collaboration-feature |
| `excalidraw-room` (the relay): Express plus Socket.IO; events `join-room`, `server-broadcast`, `server-volatile-broadcast`, `user-follow`; opaque payloads; no persistence; no authentication or authorization (any client may join any room id). Last push 2024-07-12. | Verified: https://raw.githubusercontent.com/excalidraw/excalidraw-room/master/src/index.ts and GitHub API |
| Accessibility, mobile UI quality, large-board performance beyond this repo's measurements. | Not verified in primary sources this session |

Consequence for collaboration: excalidraw.com's model is encrypted client-to-client relay with no server-side authority. That model cannot enforce read-only, revocation or a server-side stale check. We reuse its *merge rule* (version/versionNonce), not its *deployment shape*.

## 4. Alternatives considered

| Option | Verdict |
|---|---|
| **A. Excalidraw 0.18.1** | Recommended. Elements, tools, bound arrows, text, images, freehand and touch UI exist. Costs: bundle size, dense-board performance, advisories, beta skeleton API, broken `@excalidraw/math` typings. |
| **B. Custom hybrid board** (existing prototype) | Best measured performance and cleanest INV-2. But only frame, card, text and connector exist; every other whiteboard feature and the sync layer are new. Keep as preserved work. |
| **tldraw** | Excluded by the owner on licensing grounds (2026-10-26). Context only; not evaluated. |
| Konva, Fabric, PixiJS from scratch | Same cost profile as B with less whiteboard-specific behavior. Not researched (Assumption). |

## 5. Collaboration stack comparison and recommendation

### 5.1 Two kinds of conflict, kept separate

1. **Low-level canvas conflicts**: two clients move or edit the same element, or add elements concurrently. Resolved by the canvas sync layer in this document. Granularity is the element.
2. **Semantic graph contribution conflicts**: an agent proposes a claim, card or edge for the knowledge graph while the underlying record changed. Resolved by the operation service (expected-revision preconditions, proposals, review and policy). The whiteboard never writes the graph. A board element that represents a graph object keeps the object id in `customData` (Recommendation), and the operation service stays the only graph writer.

### 5.2 Comparison

| Criterion | Option 1: `ws` relay + Postgres element store | Option 2: Yjs + Hocuspocus + y-excalidraw | Option 3: Yjs + y-websocket |
|---|---|---|---|
| Versions and licenses (Verified, npm 2026-11-02) | `ws` 8.22.1, MIT | `yjs` 13.6.33 MIT; `@hocuspocus/server` and `/provider` 4.8.0 MIT (2026-10-28); `y-excalidraw` 2.0.12 MIT (2024-12-10); `y-protocols` 1.0.7 MIT | `y-websocket` 3.1.0 MIT (2026-08-06) |
| Conflict model | Whole-element last-writer-wins by `version`/`versionNonce`, union by id (same as excalidraw.com) | CRDT, but y-excalidraw stores whole elements, so effectively element-level too (README: "not at the element key level") | Same as option 2 |
| Binding maturity | We write the client binding and server (Assumption: roughly 600 to 900 lines). Excalidraw's reconcile is reusable | Single-maintainer binding; peer `excalidraw ^0.17.6`; README todo "Add tests", "Add benchmarks". Not validated here against 0.18 `index` ordering | Same binding risk |
| Server-enforced read-only | Drop at the message handler | Hocuspocus: `connection.readOnly` set in `onAuthenticate`; update messages are not applied and the client gets a negative sync status (Verified, hooks docs and MessageReceiver.ts) | Not documented (Verified); custom server needed |
| Per-element stale check | A row compare in the same transaction as the write | Possible via server `openDirectConnection` and `transact` (Verified, DirectConnection.ts), but a human update still in flight merges afterwards as a CRDT and can silently win or lose by client id on the same key | Not supported by the stock server |
| PostgreSQL persistence | Rows per element, queryable, with a `seq` counter | Y.Doc update/snapshot blob via `onStoreDocument` (debounced); agents need element queries, so elements must be materialized too (two representations) | In-memory server; `@y/hub` for scale (Verified, README) |
| Reconnect and resync | `hello{lastSeq}` returns changes since, or full snapshot | Built-in state-vector sync | Built-in |
| Presence | Ephemeral socket messages, never persisted | Yjs awareness | Yjs awareness |
| Scale-out | Single node for milestone; later LISTEN/NOTIFY or Redis fan-out | Hocuspocus extensions (Assumption: Redis extension exists, not verified) | In-memory, not easily scaled (Verified, README) |
| Long offline merge | Not supported (not required) | Strong | Strong |
| Undo | Excalidraw local undo; multiplayer undo is unsolved upstream (Verified, blog) | Optional shared-undo plugin per y-excalidraw README | Same |
| Added to repo | `ws` only, attaches to the existing `node:http` upgrade | Three or four packages plus a second server framework beside `node:http` | Two or three packages |

### 5.3 Recommendation

**Option 1.** Decisive factors:

- The owner's stale rule is a version compare on a row, which is native to Excalidraw's model.
- Read-only, revocation, public read, provenance, agent reads and snapshots are simpler against rows than inside a CRDT blob.
- The weakest link in Option 2 is the lightly maintained binding.
- The main benefit of Yjs (offline merge) is explicitly not required.

What is given up: free awareness and undo plumbing and battle-tested resync. Mitigations: reuse `reconcileElements` on clients, full-scene resync fallback, property tests (section 12).

Fallback if the owner prefers a CRDT: Hocuspocus 4.8 with a custom binding (not y-excalidraw) that stores each element as one JSON value in a `Y.Map`. The stale check would then run through `openDirectConnection`, plus an extra rule that the server refuses to merge a late human update over an agent-authored winner of the same base. That moves the same complexity elsewhere rather than removing it.

### 5.4 Protocol sketch (Recommendation)

- **Connect:** `GET /ws/boards/{boardId}` upgraded from the existing `node:http` server. Authenticate with the existing session cookie plus an `Origin` allowlist. Resolve the Cedar decision (`board:read` or `board:edit`) and store `mode` (`read` or `edit`) on the connection.
- **Client to server:** `hello{lastSeq}`; `ops{baseSeq, elements[], files[]}` (changed elements as whole objects, batched about every 30 to 50 ms); `presence{pointer, selection, tool}` (volatile); `ping`.
- **Server to client:** `snapshot{seq, elements[], files}` or `delta{seq, elements[]}`; `ack{clientOpId, accepted[], rejected[]}`; `presence{users[]}`; `perm{mode}`.
- **Permanent rejection:** accept the upgrade, then close with a code in 4400 to 4499. The y-websocket README gives this reason: browsers hide upgrade status codes (Verified).
- **Accept rule per element:** accept if no stored element, or `incoming.version > stored.version`, or equal version and the tie rule in 6.3 favors the incoming. A rejected element is returned in `ack.rejected` with the server copy so the client adopts it.
- **Ordering:** the server assigns a monotonic per-board `seq` inside the write transaction. Resync is "everything with `seq > lastSeq`".
- **Tombstones:** keep `isDeleted` rows. Compact old tombstones after a retention window (for example 30 days); clients whose `lastSeq` predates compaction get a full snapshot.
- **Z-order:** elements carry fractional `index`. Concurrent inserts may collide; clients repair using `reconcileElements`, which calls `syncInvalidIndices` (Verified, reconcile.ts). The server stores the index it receives.
- **Files:** Excalidraw keeps image bytes in `files` keyed by `fileId`, apart from elements. Store in a `board_files` table or object store keyed by content hash; enforce size and content-type allowlists server-side.

## 6. Agent edits and stale-check design

### 6.1 Reads

- `read_board(boardId)` returns `seq`, and for each element: `id`, `type`, `x`, `y`, `width`, `height`, `version`, `versionNonce`, `authorKind`, `authorId`, `updatedAt`, text or label, `containerId`, `boundElements`, `frameId`, `groupIds`, `customData`. It also returns the derived digest (6.5) and file metadata. The agent keeps `(version, versionNonce)` for every element it may edit.
- External MCP agents may read the human board only. The AI board is readable and writable by agents holding the grant. Enforcement is a server check on `board.kind` and the principal's Cedar decision, not a client flag (Recommendation).

### 6.2 Writes

`apply_board_edit(boardId, edits[])`, each edit one of `create{skeleton or element}`, `update{id, readVersion, readVersionNonce, patch}`, `delete{id, readVersion, readVersionNonce}`.

Skeleton conversion: `convertToExcalidrawElements` creates elements and may need text measurement. Whether it runs in Node is unverified (Assumption). If not, convert in the browser worker used for snapshots, or require agents to send fully formed elements.

Server algorithm, one Postgres transaction per request, row locks on touched ids:

1. Read stored rows for all touched ids with `FOR UPDATE`.
2. For `update` and `delete`: if stored `(version, versionNonce)` differs from the read pair, reject that edit as `STALE` and return the current element.
3. INV-2 rule: reject any `update` or `delete` of a `freedraw` element whose author is human, regardless of version.
4. Referential check: for arrows, labels and frames, reject edits that would leave `startBinding`, `endBinding`, `containerId`, `boundElements` or frame `children` dangling.
5. Apply: `version = stored.version + 1`, fresh `versionNonce`, `updated = now`, author columns set to the agent principal, new `seq`; append to the internal element log.
6. Broadcast `delta` to connected clients and return per-edit results to the agent.

Batch semantics: default per-edit independence, with `atomic: true` available and recommended for edits that reference each other (an arrow and its endpoints).

### 6.3 Human and agent races

- **Equal-version tie:** Excalidraw's default (lower nonce wins) could silently drop a human edit. Rule: on equal `version`, the human-authored element wins. The agent's write is not lost silently; its next read sees the human version, and any later agent edit based on the old pair is rejected as stale.
- **Human edit based on an older version than the current agent version:** normal reconcile (higher version wins). Clients keep Excalidraw's local-first protections for the element being edited, resized or created (Verified, reconcile.ts), so an in-progress human gesture is not overwritten by an arriving agent delta.
- **Human-human:** normal Excalidraw reconcile, no special handling.
- **Delete versus edit:** a delete is an `isDeleted: true` version bump and goes through the same check. A human delete beats an agent update based on an older version (the update is stale).
- **Moves with bound arrows:** an agent move touches both the shape and its bound arrows. Each is a separate row checked separately; if any is stale, the move is rejected (atomic) so bindings do not dangle.
- **Not covered by the stale rule:** a human who started a gesture before the agent write and finishes after it. The human's final write has a lower base than the agent's version; the server accepts it only if its version is higher, which the client's own increment normally produces. The client sees the agent delta mid-gesture only through reconcile's local-first guard. This is acceptable but should be tested explicitly.

### 6.4 Provenance

- Columns on the element row, set only from the authenticated connection: `created_by_kind`, `created_by_id`, `last_author_kind` (`human` or `agent`), `last_author_id`, `last_author_at`, `agent_run_id` (nullable).
- Internal append-only `board_element_log(board_id, seq, element_id, version, author_kind, author_id, op, at)` for audit and a future "what did the agent change" view. No user-facing version history, as required. Retention window to be set; pruning allowed.
- The client may show an agent badge using the server-sent author map. Do not trust `customData` for security; client payloads can forge it.
- Coarse audit through the operation service: one receipt per agent request (principal, board, edit counts, `seq` range), not per element (Recommendation).

### 6.5 Semantic understanding beyond coordinates

Coordinates alone are not understanding. The server builds a derived scene digest on read; it is computed, not stored as truth:

- Text of every text element and container label; frame and group membership.
- An arrow graph from `startBinding` and `endBinding`: an adjacency list and one sentence per edge ("A --label--> B").
- Containment (shape inside shape or frame), proximity clusters, and a reading-order list (top-to-bottom, left-to-right within each frame).
- An image list with file ids.
- Freedraw has no text. The digest gives only a bounding box and a crop reference. Handwriting recognition is a separate later decision (Assumption: out of milestone scope).
- Always return the rendered PNG alongside the JSON; vision-capable agents use the image for what the digest cannot express.

## 7. Snapshot rendering for agents

| Approach | Assessment |
|---|---|
| **Server-side headless Chromium** (Recommendation) | A render worker loads a minimal page bundling the same Excalidraw build, calls `restoreElements` then `exportToSvg` or `exportToBlob(image/png)` with stored elements and files, and returns bytes. Same fonts (self-hosted via `EXCALIDRAW_ASSET_PATH`) and renderer as users. The repo already ships Playwright and Chromium for tests. Production needs a pooled browser, render timeout and memory cap. |
| Node with jsdom and a canvas shim | The docs do not describe Node usage (Verified silence). Fonts and text measurement need Canvas 2D. Assumed brittle. Not recommended; no Experiment was run because the headless-browser path exists. |
| Client-provided snapshot | A connected client uploads `exportToBlob`. Cheap, but untrusted and unavailable when nobody is online. Fallback only, stamped with `seq` and marked client-supplied. |
| SVG versus PNG | `exportToSvg` can embed the scene (`exportEmbedScene`), useful for round trips but larger. Provide both; PNG is the most portable for vision models. |

Details (Recommendation):

- Cache by `(boardId, seq, options)` with a short TTL.
- Support region export (frame or bounding box) so agents can inspect part of a large board.
- Run the worker as a separate process with a read-only database token or fed elements by the caller.
- Sanitize exported SVG; do not execute embedded content.

## 8. Integration with the existing architecture (Recommendation)

| Concern | Where it lives |
|---|---|
| Board creation, kind (`human` or `ai`), project link, rename, archive | Operation service. `CreateBoard` is extended with `kind`; the two boards are created together or lazily with idempotency keys like the current panel. Requires a schema change; none made here. |
| Authorization | Cedar through the existing evaluator at connect time and on revalidation. Candidate actions: `board:read`, `board:edit`, `board:agent_write`. |
| Element rows, files, presence, element log | New board-sync module in `packages/api` (or a new `packages/board-sync`) with its own Postgres tables. These are not revisioned operation-service records. |
| Agent edits | MCP tool, then the board-sync service API (same code path as 6.2), then one coarse receipt in the operation service. |
| Graph contributions derived from a board | Existing proposal flow. A board element stores the graph object id; no automatic sync between boards or into the graph. |
| Public projects, anonymous read | Anonymous sockets get `mode: read` only when the project is public, with connection caps and per-IP rate limits. |
| Existing ink tables and HTTP ink sync | Left in place and unused by the new canvas until the owner retires them. |

Why not one operation per edit: the operation service performs Serializable transactions, revision appends, idempotency, authorization evaluation and receipts per call. A drag produces tens of updates per second per user. That is too heavy and the wrong semantics, since a drag is not a reviewed or auditable contribution.

## 9. Permissions in the sync layer

- Authenticate on upgrade with the session cookie and an `Origin` allowlist. Anonymous connections only for public projects, read mode.
- The connection carries `mode`. A `read` connection's `ops` are dropped and answered with a rejection; they are never applied. Hocuspocus uses the same pattern for `readOnly` (Verified), which supports it as the standard approach.
- **Revocation:** the operation service emits an event (or board-sync polls a permission version) and the server sends `perm{mode}` or closes with 4403. Target a few seconds (a proposal, not a measured value). Also recheck on each `ops` message against a decision cached for a short TTL (for example 5 seconds).
- **Agent principals** use an HTTP endpoint, not a WebSocket that can emit `ops`. It enforces: human board is read only (by `board.kind`); AI board is write per grant. Agents never obtain a writable socket on the human board.
- **Limits:** maximum message size; per-connection ops rate; element count cap per board; file size cap; JSON schema validation of elements (reject unknown types and oversize `points`); validation of `link` URLs (http and https only) and an allowlist for embeddable iframes, because stored XSS through links and embeds is a plausible surface (Assumption, to be tested).
- Reject element ids that already exist on a different board.
- Snapshot and export endpoints require the same board permission.

## 10. Device and browser baseline

Facts:

- Excalidraw's production `browserslist` is `>0.2%`, not dead, not IE <= 11, not Safari < 12, not Edge < 79, not Chrome < 70, not Samsung < 10 (Verified, installed package.json). That is a low floor and not a promise of good touch or pen behavior.
- Prior validation in this repo: Chromium 156 headless on Windows with synthetic pointer events. Real devices, Safari, Firefox and real IME remain unverified (Repository observation, canvas.md "Unverified").

Proposed support matrix (Recommendation; targets, not claims):

| Tier | Browsers | Inputs |
|---|---|---|
| Tier 1: tested each release | Chrome and Edge current and previous on Windows and macOS; Safari current on macOS; Safari on iPadOS and iOS current and previous; Chrome on Android current | mouse, keyboard, touch, Apple Pencil, Android stylus |
| Tier 2: manual smoke before milestone exit | Firefox current on desktop and Android; Samsung Internet current | mouse, touch |
| Unsupported | IE, legacy Edge, browsers older than about two years | |

What to test, with thresholds to be set with the owner:

1. Draw, erase and select with mouse, touch and pen on one real device per Tier 1 platform; palm rejection with Apple Pencil on iPad; finger pan and zoom while a pen is in use.
2. Two-finger pinch and pan while an element is selected; accidental ink from a resting palm.
3. On-screen keyboard and text editing on iOS and Android (viewport resize, IME composition for Japanese, Chinese and Korean).
4. Usability at 360 px width and whether Excalidraw's mobile layout needs custom chrome (Assumption: not evaluated).
5. Reconnect: airplane mode mid-edit, Wi-Fi to cellular switch, tab backgrounded for 5 minutes (iOS suspends sockets), then verify resync and no lost elements.
6. Large-board performance on a mid-range Android phone and an iPad at 500 and 2,000 elements, including image-heavy boards: frame times and memory.
7. Accessibility: keyboard-only flow, screen reader labels, contrast and focus. Excalidraw's accessibility is not documented in sources read here (Assumption: limited). Prototype B had reading-order keyboard navigation that Excalidraw will not match; the owner sets the bar.
8. Collaboration: 10 simultaneous editors, one throttled link, one read-only viewer; confirm dropped read-only updates and revocation timing.
9. Secure context: `getCoalescedEvents` requires HTTPS (Repository observation); real-device testing needs trusted HTTPS.

## 11. Milestone versus later

**Milestone (first working collaborative board):**

- Excalidraw embedded in `apps/web` with self-hosted fonts and a configured tool subset.
- Two boards per project (`kind`), created via the operation service.
- `ws` board-sync service: authentication, snapshot and delta, element table with `seq`, presence (cursors, names), reconnect, read-only enforcement, public read, revocation.
- Agent read API (scene JSON plus digest) and write API with stale check, human-wins tie rule, INV-2 server rule, provenance columns and internal log.
- Snapshot worker (headless Chromium) for PNG and SVG.
- Performance gate on the real integrated component at agreed element counts; `npm audit` triage with overrides.
- Tests: pure-function unit tests of the accept and stale rules; integration tests with two WebSocket clients and an agent client against Postgres; Playwright two-context collaboration test; one real-device pass on the Tier 1 matrix.

**Later:**

- Multi-node fan-out; tombstone compaction jobs; board import and export.
- Shared undo beyond local history; OCR or vision text for handwriting.
- Yjs migration if offline editing becomes a requirement.
- ink-core journal integration if device tests lose strokes.
- Follow mode, comments on the board, region locks against agents.
- Property-level merge of the same element (even excalidraw.com does not do it; Verified, blog).

## 12. Risks

| Risk | Severity | Mitigation |
|---|---|---|
| Dense-board performance (149.1 ms save, p50 233 ms frames in this repo's test) | High | Agree target sizes; measure the real component; simplify freedraw on pen-up; cap points per element |
| Advisories (nanoid, lodash-es, katex) with fixes only on master while `latest` is 0.18.1 | Medium | Re-audit now; npm `overrides`; pin exact version; consider `next` tag only with owner approval |
| Custom sync correctness (reconcile, resync, tombstones) | Medium-High | Pure-function core with property tests (random interleavings must converge); reuse `reconcileElements`; full-scene fallback |
| Broken typings (`@excalidraw/math` unresolved) | Low-Medium | Ambient type shim (already needed in the prototype) |
| `convertToExcalidrawElements` is beta and may need browser APIs | Medium | Convert in the render worker or accept full elements; contract tests pinned to 0.18.1 |
| Agent edits appear under a human's hands | Medium | Local-first guard in reconcile; "agent is editing" presence indicator; region soft lock later |
| iOS socket suspension and mobile network churn | Medium | Heartbeat, seq-based resync, backoff with jitter; test item 5 |
| Single-node in-process rooms | Medium at scale | Document the limit; fan-out layer later |
| Stored XSS via links, embeddables or SVG export | Medium | Server validation, allowlist, SVG sanitization, CSP |
| Original-ink exactness lost after human resize | Low-Medium | `board_ink_original` side table (2.4) |
| Slow stable release cadence (about one per year) | Low-Medium | Accept; avoid forking |
| Shelving B, ink-core and packages/ink | Cost | Preserve as non-active; do not delete |

## 13. Open questions for the owner

1. Confirm reversing D5 to Excalidraw given the dense-board failure. What board size (elements and freedraw count) must meet 60 fps and a 100 ms active save?
2. INV-2 wording: is "automation never alters human ink; humans may edit their own ink" the rule? Must original points stay recoverable after a human resize (side table), or is that unnecessary?
3. Does the stale check apply to every prior author (human and other agents)? Recommendation: yes.
4. Default for a batch with some stale edits: partial apply or all-or-nothing?
5. Should humans be able to lock an element or region against agents on the AI board, beyond the stale rule?
6. Privacy of rendering: are agent-visible PNG snapshots acceptable for private projects, and are snapshots retained or ephemeral?
7. Accessibility bar beyond Excalidraw's built-in behavior (the custom board had reading-order keyboard navigation).
8. Acceptable revocation latency (proposed: a few seconds) and anonymous viewer caps for public projects.
9. Are image uploads in scope for the milestone (size cap, storage, scanning)?
10. Is single-node deployment acceptable for the milestone?
11. Should the ink-core crash journal be revived for pen input on mobile, pending real-device results?

## 14. Unverified items

- `convertToExcalidrawElements` outside a browser; how Excalidraw persists an in-flight freedraw stroke; mobile layout quality; accessibility; large-board performance beyond this repo's measurements.
- Whether `customData` survives every editor path; the Hocuspocus Redis extension; y-excalidraw compatibility with 0.18.x (it declares peer `^0.17.6`).
- Advisory status of the current `latest`, and reachability.
- The current wording of INV-2 (the working tree is modified).
- Size estimates for the custom sync code (600 to 900 lines) are guesses.
- No Experiments were run.

## 15. Sources (all accessed 2026-11-02)

- npm registry: https://registry.npmjs.org/@excalidraw/excalidraw ; /yjs ; /y-websocket ; /@hocuspocus/server ; /@hocuspocus/provider ; /y-excalidraw ; /y-protocols ; /ws
- GitHub API: https://api.github.com/repos/excalidraw/excalidraw (plus /commits and /releases); repos excalidraw/excalidraw-room, ueberdosis/hocuspocus, yjs/y-websocket
- Excalidraw docs: https://docs.excalidraw.com/docs/@excalidraw/excalidraw/api/props/excalidraw-api ; .../api/utils/export ; .../api/excalidraw-element-skeleton ; .../installation
- Excalidraw source: https://raw.githubusercontent.com/excalidraw/excalidraw/master/packages/excalidraw/data/reconcile.ts
- excalidraw-room: https://raw.githubusercontent.com/excalidraw/excalidraw-room/master/src/index.ts
- Collaboration blog: https://plus.excalidraw.com/blog/building-excalidraw-p2p-collaboration-feature (redirect from blog.excalidraw.com)
- y-excalidraw README via npm registry (repository github.com/RahulBadenkal/y-excalidraw)
- Hocuspocus: https://tiptap.dev/docs/hocuspocus/server/hooks ; https://raw.githubusercontent.com/ueberdosis/hocuspocus/main/packages/server/src/DirectConnection.ts ; .../MessageReceiver.ts ; README
- y-websocket README: https://raw.githubusercontent.com/yjs/y-websocket/master/README.md
- Repository: docs/decisions/canvas.md; docs/decisions/product-redefinition-2026-11-02.md; docs/cboard_prd.md (WB-02); prototypes/excalidraw/src/adapter.ts; apps/web/src/board/BoardPanel.tsx; packages/operation-service/src; installed node_modules/@excalidraw/excalidraw 0.18.1 type definitions.
