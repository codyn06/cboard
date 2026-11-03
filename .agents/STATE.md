# cboard shared state
Updated: 2026-11-02 by Claude · Branch: feat/phase2-grounded-qa · Product redefined; docs refactor uncommitted. Phase 1 and Phase 0 notes follow unchanged.

## Current
- **Throwaway MVP prototype (2026-11-02), branch `prototype/mvp` (pushed; PR #9):** `prototypes/mvp/` (Vite+React+Excalidraw 0.18.1, one Node server with REST/WS/MCP on 5400, JSON-file state). Run: `npm run dev -w @cboard/proto-mvp`; see its README. 55 vitest tests, typecheck and lint pass; Playwright checks and one real Claude Code MCP session passed. Owner-requested extension not yet in the product definition: multiple human and AI boards per project (AI boards record source human boards; agents may create AI boards only, with optional source boards per D-22). Owner decision D-20 (2026-11-02): agents keep control of agent-created AI-board elements even after a human edit (prototype updated); they never modify human-created elements, and every agent edit carries base_version so a later human edit wins as STALE_ELEMENT.
**Product redefined by the owner on 2026-11-02.** Canonical requirements: `docs/product-definition.md`. Decisions: `docs/decisions/product-redefinition-2026-11-02.md`. Plan: `docs/plans/local-milestone.md`. Research: `docs/research/`. Index of superseded work: `docs/archive/README.md`.
- Owner decisions D-12..D-14 (2026-11-02): visual graph view required (D-12); answering assistant (Ask) removed, milestone has no inference (D-13); graph contributions auto-apply unless conflicting, conflicts return to the agent, no human graph review queue (D-14). Docs updated accordingly. UI designs exist in Figma file pV6Bg2DyPzaFuF9a7Orzcx (page "cboard MVP UI": 5 desktop screens; tablet/phone not built because the Figma MCP Starter-plan call limit was reached). They show the Ask panel and a human review queue for graph changes, which are superseded by D-13/D-14 and need updating.
- Owner decisions D-15..D-18 (2026-11-02, fourth round): the typed graph REPLACES research/planning/handoff documents (D-15); documents are read-only generated views of the graph with Markdown export (D-16); humans only view the graph, agents and the code-context extractor write it (D-17, owner-withdraw question open); optional `packages/code-context` tree-sitter extractor + `cboard-context` CLI replaces Graphify (D-18, plan task T6c). The Figma designs additionally need a graph view with type/layer toggles and document-view pages; the human review panel is obsolete (no human approval of anything).
- Stage: research and documentation refactor complete, uncommitted (spec files need `ALLOW_SPEC_EDIT=1` to commit), awaiting owner review.
- Next: `docs/plans/local-milestone.md` Wave 1 (T1-T3), once the owner authorizes it. Nothing is in progress.
- NOT authorized yet: implementation, dependency installs, migrations, external model calls, push/PR/merge.
- SUPERSEDED (do not implement): the 2026-11-01 Q&A-first Phase 2 authorization and plan (`~/.claude/plans/phase2-grounded-qa.md`), and the research-job plan (`~/.claude/plans/pasted-content-id-67fd-move-on-robust-emerson.md`).
- Environment note (updated 2026-11-02): `core.longpaths=true` is set in `.git/config`, so worktrees work. Parallel-agent worktrees live in-repo under `.claude/worktrees/<run>/<task>` (gitignored and excluded from ESLint).

### Preserved work
- Branch `wf/p2qa/checkpoint-a` (worktree `C:\wt\p2qa\checkpoint-a`): `39339d1` Q&A contracts and READ ONLY transaction option; `8bfb7b7` WIP `packages/qa`, unverified. Reusable ideas: `Db.readOnly`, ModelAdapter and stub.
- Branch `wip/phase2-research-jobs`, `7daac7b`: partial research-job contracts. Superseded, not for merge.
- Branch `feat/phase2-checkpoint-a`, `de8712e`: obsolete STATE authorization commit.
- Worktree `C:\Users\nguye\repos\cboard-phase1`.
- Backup of the 2026-11-01 spec clarifications: `~/.claude/plans/phase2-spec-corrections.patch`.

## Phase 1 (human evidence loop)
**A0 (shared contracts and migration 003) is COMPLETE and user-accepted.** Local commits, not pushed: e54fc85 contracts/submitAsHuman/SealStroke; c2706dc migration 003 + preflight; 23be9f7 expected-revision enforcement. Per-commit isolated verification (unit 135/135; PostgreSQL 279, 294, 298 tests; format/lint/typecheck pass) and inherited-vs-rerun evidence: `.agents/handoff/phase1-a0.md`.
**Phase 1 status: accepted with documented exceptions (user, 2026-10-29).** Not MVP completion and not production readiness. The dependent slices are committed locally on this branch (`a9e4ee4..2a2600b`, then evidence/acceptance docs). Not pushed. Sanitized evidence and the acceptance decision: `docs/decisions/evidence/phase1-closeout-2026-10-29/` (README section 6, `final-verification.md`). The performance requirement is NOT marked passed.
Recorded results: unit 313/313; integration 610/610; browser 107 passed, 1 failed (custom-board PERF_dense_2000_objects 144.6 ms vs the unchanged 100 ms threshold). Consistent sub-100 ms performance is not demonstrated; no Phase 1 regression established (baseline 52e7f3c also fails intermittently).
**Accepted exceptions:**
1. Intermittent custom-board durable-save latency above the unchanged 100 ms gate.
2. Teardown fix (`dropDatabaseAfterClose`) implemented with limited evidence of effectiveness (1/900 before, 0/900 after; not statistically demonstrated).
3. The original web ink flake (`Expected 2 / Received 1`, stack not preserved) remains unreproduced; persistence wait and diagnostics added, 20/20 pass afterwards.
4. Outstanding real-device, palm rejection, IME, cross-browser, HTTPS-trust and dense-frame validation.
5. Manual development setup was not exercised.
Retained limits: dev-only signed-cookie auth; raw source content retention unresolved (retained as stored); Excalidraw comparison failure unchanged and separate.
**Phase 1 scope decision (user, 2026-10-29):** cards, frames and connectors are DEFERRED from this human evidence-loop milestone. Their MVP requirements (WB-05, WB-10, WB-11, WB-09 formalization) remain outstanding and stay on the roadmap. Do not add them in this milestone, and do not describe the overall MVP as complete.
Open performance note: the custom-board PERF_dense_2000_objects 100 ms gate fails intermittently at the accepted baseline 52e7f3c and at the current tree (single-flush stall); the threshold is unchanged and gate evaluation awaits a user decision. Excalidraw's failure is documented separately.
Known limits: TS/SQL identity normalizers differ on dot segments, backslashes, shorthand IPv4, percent-escaped hosts (dedup limitation). Phase 0 device/IME/browser/HTTPS/dense-frame validation remains outstanding.

## Phase
Phase 0, weeks 1–4: Operations, revisions, Cedar, canvas prototypes.
**Phase 0 foundations/prototype gate SATISFIED for B, explicitly accepted by the user on 2026-10-27.** D5 SELECTED: B (custom hybrid board). This acceptance covers the approved Phase 0 scope, not product readiness or unverified capabilities.
Tradeoff recorded: stronger ink ownership and measured performance vs greater product implementation cost. The Excalidraw prototype stays as a comparison artifact.

## Current status (2026-10-27, closeout)
Comparison: docs/decisions/canvas.md. Latest report: docs/decisions/evidence/d5-closeout-2026-10-27-run05-final/closeout.md. All original failures and reruns retained separately. Final commit proposal: docs/decisions/phase0-commit-plan.md.
- Final run05: 119 integration +15 unit passed in a fresh disposable PostgreSQL instance, exit 0. Browser 93 passed/1 failed, exit 1 (Excalidraw 42 pass/1 fail; custom-board 51 pass). Dense active save 149.1 ms exceeds unchanged 100 ms; no navigation error/backpressure timeout. Prior run04 passed all 134 +94 tests, normal exits; it does not erase run05. Historical before/after hash manifests match (115 entries).
- Normal integration setup validates pre-provisioned direct logins and role attributes/memberships without role DDL/password changes. test:isolated initializes, identifies, provisions, stops and removes only its fresh local instance. Shared-role attribute snapshots unchanged. Windows sandbox blocks launch/teardown; final suites ran unsandboxed normally.
- Controlled Vite full reload reproduced navigation error; test-only servers now disable watcher/HMR and retain failure trace/lifecycle diagnostics. Exact historical run01 cause remains unknown (no trace then). Normal dev commands unchanged.
- Backpressure original capture progressed to 50k points in 47.7 s (full test 53.9 s); coalesced dispatch retains all 50k samples and equality/no-duplicate/recovery assertions, targeted 9.3 s and full suites passed, same timeout. Partially durable chunks unverified.
- After run05: format/lint/typecheck/both production builds/diff check and Graphify update passed. harness.ts stays LF. Final changed-code audit found no invariant violations. Conditional projection repair and DB consistency-only boundary remain.
- Run05 active-save maxima: Excalidraw offscreen/dense 71.1/149.1 ms; custom offscreen/dense 54.9/93.4 ms. Diagnostic 149.6 ms and historical 130.9 ms failures retained. Robust 100 ms saves and dense 60 fps unestablished.
- User acceptance: Excalidraw's 149.1 ms >100 ms remains a failed automated check, accepted only as a limitation of the unselected comparison prototype; no further Phase 0 Excalidraw optimization required. The threshold is unchanged; the full suite is not labeled passing.
- Separate unverified coverage: real pens/devices/palm rejection, real IME, Safari/Firefox, device HTTPS trust, partially durable backpressure, real clipboard paste and Excalidraw Mermaid entry. These do not excuse the automated performance failure.
- Review guard (002) enforces consistency only; trusted operation service remains writer. No ad hoc runtime privilege revocation.
- Prior acceptance-only update: documentation only, without application-suite reruns in that prior turn. Run05 JSON and unchanged role snapshots inspected; 114 currently present manifest files matched their hashes. One generated diagnostic results.json recorded in the historical manifest was already absent; see the report. Historical manifests remain untouched.
- Commit-review checks (separate from run05): format/lint/typecheck, isolated 134 tests, Excalidraw-specific 16 browser tests, custom-board 51 browser tests, full browser 94 tests, and both production builds passed. npm ci dry-run first exposed missing custom-board lock metadata; two local workspace records corrected it, with no external dependency changes, and the dry-run passed. All 124 preserved evidence files match their starting hashes; JSON and trace archives validate.

## Approvals and open decisions
- Approved: npm workspaces and dependency set; TypeScript, local PostgreSQL, Cedar; Yjs deferred (2026-11-02: Yjs not adopted; custom WebSocket sync chosen); repo-root React 19.3.1 declaration.
- D1: application validators with structured repair reports. D4: conditional single-object updates, Serializable multi-object invariants, bounded 40001 retries. D9: local PostgreSQL only.
- D5: SELECTED B (user, 2026-10-27); REVERSED to A (Excalidraw + custom WebSocket sync) by the owner on 2026-11-02. tldraw excluded (952b882).
- Migration 002 + schema_migrations are within the approved plan. Untracked tooling (.claude/settings.json, .claude/hooks/graphify-*.sh) is not part of this closeout.
- CanonicalRef.pinned.revision stays optional in contracts; prototypes narrow by kind (revisioned kinds need a revision, immutable ones pinned by ID).

## Approved closeout commit scope
- Slice A: prototypes/excalidraw, shared tests/browser contracts and playwright.config.ts (ports via CBOARD_PORT_A/B). ink-core implementation is already committed in dd11088 and has no current diff.
- Slice B: prototypes/custom-board, tests/browser/custom-board.spec.ts.
- Slice C: packages/postgres (migrate.ts, migrations/002_review_status_guard.sql), tests/integration, isolated PostgreSQL runner/package script and README instructions.
- docs/decisions/canvas.md and pen-test-protocol.md updated (authorized).

## Known notes
- Preflight netstat observed listeners 5174/pid7904 and 5274/pid25072; neither was stopped. Process command-line inventory was denied; node process IDs are recorded in run01/context.json.
- Unverified: real pens/devices, hardware palm rejection, real IME, Safari/Firefox, device HTTPS trust.
- node-postgres warns pgpass password lookup is deprecated; plan: pass credentials via env instead (not trivial, not changed).
- Advisories/license: .agents/handoff/slice-d-findings.md (11 package entries, 8 unique GHSAs; katex reachability unknown).

## Next step
1. Phase 1 is accepted; nothing is in progress. Follow-up items are recorded (not started) in `docs/decisions/evidence/phase1-closeout-2026-10-29/README.md` section 6: gate evaluation/stall, teardown evidence and other FORCE-drop sites, ink-flake watch, device/browser validation, manual setup, auth and retention, deferred board features. Do not push. (Superseded 2026-11-01: see the Phase 2 grounded Q&A section.)
2. Keep cards/frames/connectors deferred (WB-05, WB-10, WB-11, WB-09 formalization outstanding) and real-device, IME, cross-browser, HTTPS-trust and dense-frame validation explicitly outstanding.

## Lookup
- Use spec-slice.sh for requirement IDs and invariant definitions, including docs/invariants.md.
