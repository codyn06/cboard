# Graphify repair handoff (2026-10-27)

Scope: local Graphify index and agent navigation rules only. No application work, no commit.

## Before
- Branch `feat/phase0-contract-review`, HEAD `2a7ca4c`, 23 dirty/untracked paths.
- `graph.json`: 248 nodes, `built_at_commit` 37a02d5, nothing under packages/, prototypes/, tests/ (`ManagedIdbStore` query missed).
- Recoverable copies (session scratchpad `snap2/` and `graphify-out.bak/`): original graph, manifest, report, cache; plus the graph before the targeted refresh (`graph.pre-target.json`). Graphify also keeps a dated backup in `graphify-out/2026-10-27/`.

## Procedure and results
1. `graphify update . --no-cluster` (AST only, local, no LLM or key, no `--force`): 248 -> 1635 nodes. Indexed from the working tree, including untracked files.
2. `graphify cluster-only . --no-label`.
3. Full-doc semantic re-extraction was attempted and NOT applied: the safeguard blocked it (23 saved semantic nodes would be lost) and the fresh PRD/research extraction was coarser. No global `--force`.
4. Targeted refresh of 4 files only (`AGENTS.md`, `.agents/STATE.md`, `doc-librarian.md`, `invariant-auditor.md`), after correcting stale source text first (below):
   - Extraction by a subagent given the old node list: reuse an id only for the same concept. Output kept: scratchpad `target_chunk.json` and `gen.py` (not deleted).
   - File-scoped comparison: 22 retained/updated, 23 added, 2 removed. Removed (obsolete, source text changed): `agents_state_phase_0` ("specs indexed, harness ready, 0 app code") -> `agents_state_phase_0_gate`; `agents_state_next_step` ("pick Phase 0 scope") -> `agents_state_resume_slices_next_step`.
   - Edges: 33 target-owned edges superseded by the new extraction (3 touched removed nodes); 0 edges owned by other files lost or gained.
   - `build_merge` run with `dedup=False`: default exact-label dedup folded `agents_md_inv_2` into the research doc's node and re-pointed other files' edges, so it was turned off.
   - Persisted with `to_json(force=True)` plus `original_links` (restores parallel edges). Limitation: Graphify has no per-node removal allowance (only whole-deleted-file), so the two deliberate removals required `force=True` on this validated, file-scoped merge. It was not a global replacement.
   - Validated vs the pre-change snapshot: all 1611 nodes outside the 4 files identical (including all 139 PRD/research nodes), 0 non-target edges lost, 0 dangling edges.
5. Final: 1656 nodes, 3687 edges, 6 hyperedges, 105 communities, `built_at_commit` `2a7ca4c`.

## Source text corrected before extraction (graph cannot fix wrong source)
- `AGENTS.md`: "Not yet scaffolded" -> workspaces exist under `packages/` and `prototypes/`. NOT changed: Ask-first line "Scaffolding application code. Phase 0 has none yet." (permission boundary wording; user to decide).
- `.agents/STATE.md`: replaced the "not started / not yet tested / broken" slice A/B/C statements with a dated observation of which files exist. Test results are NOT known; no tests were run. The "Updated:" header and "Next step" were not edited.
- `CLAUDE.md`: my earlier behavioral line removed; it is a pointer again.

## Coverage and gaps
- Indexed: packages/{contracts,authorization,operation-service,postgres}/src, prototypes/{ink-core,custom-board,excalidraw}/src, tests/{browser,integration,unit}, configs. Untracked files confirmed as `source_file`s: `prototypes/custom-board/**`, `excalidraw/src/{cards,dev-hook,pinch,seed}.ts`, `tests/browser/custom-board.spec.ts`, `tests/integration/migrate.test.ts`.
- GAP: `packages/postgres/migrations/*.sql` (incl. `002_review_status_guard.sql`) are NOT indexed (no SQL parser; installing `tree_sitter_sql` was declined). A missing graph node is never evidence of missing migration logic. Read migrations directly during DB work (rule is in `AGENTS.md`).
- GAP: `packages/*/src/index.ts` and `eslint.config.js` yield no symbols.
- GAP: other doc nodes (PRD/research/phase0-contracts/skills) are the earlier extraction, deliberately unchanged this repair.
- GAP: the new hyperedge from the targeted extraction was not persisted (still 6 hyperedges).
- GAP: STATE.md nodes describe the file's text, not verified project health.

## Sample queries (verified against source)
- `graphify query "InkSession ManagedIdbStore"` -> `prototypes/ink-core/src/session.ts:122`, `store.ts:447`.
- `"input ownership persistence retry"` -> `recorder.ts` (`.retry` :238), `tests/browser/input-contract.ts`.
- `"excalidraw adapter browser contract"` -> `prototypes/excalidraw/src/adapter.ts:141`, `tests/browser/excalidraw.spec.ts`.
- `"migration runner review status guard"` -> `packages/postgres/src/migrate.ts` (`verifyPhase0` :229), `tests/integration/migrate.test.ts` (`guardTriggers` :90).
- `"custom-board gestures"` -> `prototypes/custom-board/src/gestures.ts:49`, `scene.ts`, `main.ts`.
- `"graphify navigation rule subagent receipt"` -> AGENTS.md rule nodes.

## Freshness
Snapshot of the working tree at build time (HEAD `2a7ca4c` plus uncommitted files as of this run); later edits are invisible. Check `built_at_commit` vs `git rev-parse HEAD` and that touched files appear as `src=`. Code refresh: `graphify update . --no-cluster && graphify cluster-only . --no-label`. Doc changes need `/graphify . --update` or a file-scoped reconciliation like step 4; do not use a global `--force`. `graphify-out/` is gitignored.
