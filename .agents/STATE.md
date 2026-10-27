# cboard shared state
Updated: 2026-10-26 by Claude Code · Branch: main · Last commit: 37a02d5

## Phase
Phase 0: specs indexed, multi-agent harness ready, 0 app code written.

## Active work
- Goal: cross-agent harness (AGENTS.md, 5 skills, bridges, guards). Done.
- Requirement IDs in play: none yet
- Files touched: AGENTS.md, CLAUDE.md, GEMINI.md, .agents/, .claude/, .cursor/, .github/, .githooks/, scripts/

## Status
- Done this session: indexed docs/ (spec-navigator/references/doc-index.md); spec-slice.sh verified
- Tests: no app tests yet; spec-slice.sh smoke-tested on INV-27, T21, D5
- Blockers: none

## Decision Register (research 553-575)
- Settled: none
- Leaning: D1 D2 D4 D6 D11 D12 D14 D16
- Open: D3 D5 D7 D8 D9 D10 D13 D15
- Needs user input now: D5 canvas framework (tldraw vs Excalidraw vs custom) before any canvas code

## Next step
1. With the user, pick the Phase 0 scope: a two-framework ink prototype (D5) against T1-T3, or a domain-ops skeleton.
2. Before scaffolding, get approval for the stack and package manager (AGENTS.md: Ask first).

## Notes for the next agent
- Only INV-4 and INV-27..30 are defined in docs/. Other INV numbers are inferred from citations.
- On a fresh clone run `sh scripts/install-git-hooks.sh` (git hooks and the .claude/skills link).
