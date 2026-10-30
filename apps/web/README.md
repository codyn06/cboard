# @cboard/web

React + Vite client for the Phase 1 human evidence loop. No libraries beyond React and
`@cboard/{contracts,ink}`.

Run: start the API (see `packages/api/README.md`, with `devMintToken` and an `ingest` handler),
then `npm run dev -w @cboard/web`. `/v1` is proxied to `CBOARD_API_ORIGIN` (default
`http://127.0.0.1:5394`); the page is on `CBOARD_WEB_PORT` (default 5393). When the API is
behind this proxy, pass `allowedOrigins: ["http://127.0.0.1:5393"]` to `createApiServer`.
Build: `npm run build:web` (output in `apps/web/dist/site`).

What it does: development sign-in, workspace selection (membership only), ingest by URL, paste
or upload (a retry resends the same request id and ids), the immutable snapshot with structure,
anchored excerpts, claims, explicit evidence relationships (a drawn connector never becomes one,
WB-09), human review, reword with `needs_reassessment`, explicit reassessment, and board ink
persisted in IndexedDB and synced over HTTP.

Wording rules: structural validity is never shown as verification (INV-30); review is a human
judgment bound to the claim revision it judged and never reads as covering a later one;
numbers carry their INV-4 kind (excerpt numbers are "reported"; numbers typed into a claim are
"unclassified"). There is no AI review UI.

Limits: development sessions only (no production login), one board per workspace, no workspace
creation (membership is provisioned out of band), and no real-pen/IME/Safari/Firefox coverage.
Browser spec: `npm run test:browser -- --project=web` (`tests/browser/web-evidence.spec.ts`).
