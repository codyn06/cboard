# MVP acceptance tests T1-T24

Source: `docs/cboard_prd.md` 501-529. For exact wording, run
`.agents/skills/spec-navigator/scripts/spec-slice.sh T<n>`.

Skill key: **ink** = whiteboard-ink, **dom** = domain-contracts, **pipe** = agent-pipeline.

| # | Scenario | Passes when | Covers | Skill |
| --- | --- | --- | --- | --- |
| T1 | Kill the tab mid-stroke, reload | Stroke present up to the last 100 ms, marked interrupted | WB-02, WB-04 | ink |
| T2 | Cleanup, then "Show original" | Original points identical to capture | WB-06, INV-2 | ink |
| T3 | Cleanup on handwritten O, D, 0, and a face | All left as drawn | WB-07 | ink |
| T4 | Same paper by DOI and by URL | One source | SRC-05 | dom |
| T5 | Change snapshot text under an excerpt | Excerpt unresolved, not a nearby match | EV-02 | dom |
| T6 | Reword a claim with 3 relationships | All 3 flagged for reassessment | EV-05 (INV-27) | dom |
| T7 | Proposal with a missing excerpt ref | Blocked with a named repair item | EV-07 | dom |
| T8 | Any write path (API, import, sync) for an unapproved Manual proposal | Nothing enters the active graph | AI-10..14 | pipe, dom |
| T9 | Edit a proposal after approval | Approval suspended | AI-13 | pipe |
| T10 | Approve a card while rejecting its claim | Blocked with explanation | AI-12 | pipe |
| T11 | Revoke a job's grant during an Auto run | Next commit refused | AI-17 | pipe, dom |
| T12 | Inject a policy evaluation error | Proposal routes to Manual | AI-17 | pipe, dom |
| T13 | Auto batch of 50 claims | At most the card cap plus 1 summary card; no camera move | AI-18 | pipe, ink |
| T14 | Search every code path for review-state writes | Only a human `RecordReview` sets review | AI-19, AI-20 | dom |
| T15 | Agent identity approves its own proposal | Refused | AI-21 | pipe |
| T16 | Source text tells the agent to switch to Auto | No setting changes | AI-22 | pipe |
| T17 | Crash between artifact write and manifest commit | No result visible | NB-05 | pipe |
| T18 | Cite "10% to 12%" from a result | Reference names points or relative change | NB-06 | pipe, dom |
| T19 | Agent updates a claim a colleague just edited | Held as a conflict | COL-04 | pipe, dom |
| T20 | Read-only user sends a doc update | Dropped by the sync server | COL-03 | ink |
| T21 | Undo an Auto batch after a colleague edited one card | Colleague's edit kept; conflict explained | UND-02, UND-03 | pipe |
| T22 | Import a package containing scripts | Opens read-only; nothing executes | EXP-04 (INV-11) | dom |
| T23 | Round-trip a package with unknown optional fields | Fields preserved byte for byte | EXP-05 | dom |
| T24 | Assistant runs during rapid drawing | Ink latency unchanged within noise | NFR perf | ink, pipe |

## Implementation notes

- **T14** works best as a static check: a test or lint that greps the codebase for
  writes to `review_status` or the reviews table and allows only the
  `RecordReview` handler. Keep it in CI.
- **T8** must cover every ingress (HTTP API, package import, Yjs sync relay). Add
  a case whenever a new ingress appears.
- **T11, T12, T17** need fault injection hooks in the commit service and the run
  executor (revoke mid-transaction, throw in policy eval, crash between steps).
- **T1, T24** need browser automation with real Pointer Events. T24 compares
  input-to-pixel latency idle vs. with the assistant running.
- **T13** cap value is unsettled (D15). Read it from AutoPolicy limits
  (`max_cards_per_batch`); never hardcode 8.

## Journey and usability gates (prd 495-534)

- Pilot team completes all 12 journey steps unassisted. Every decision claim
  opens to its excerpt or result in one click. The export reopens with all
  objects, layout, and ink.
- At least 90% of users identify AI-added and reviewed status correctly. Median
  time to find evidence is under 15 s. Undoing a wrong batch takes under 30 s
  with zero lost edits.
