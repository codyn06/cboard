---
name: spec-navigator
description: Look up cboard spec text cheaply. Use when you need the wording of a requirement ID (WB-, SRC-, EV-, AI-, NB-, COL-, UND-, EXP-), an invariant (INV-n), an acceptance test (T1-T24), a Decision Register item (D1-D16), or a section of docs/cboard_prd.md or docs/cboard.research.md. Do not use for general coding questions that need no spec text, and never as a reason to read whole docs/ files.
---

# Spec navigator

The PRD, research reference and invariant definitions are indexed in `references/doc-index.md`. Never load a whole file.
Fetch the smallest slice that answers the question, quote IDs, and move on.

## Fetching slices

Run the script from anywhere in the repo:

```sh
.agents/skills/spec-navigator/scripts/spec-slice.sh INV-27      # definition row + header + citing rows
.agents/skills/spec-navigator/scripts/spec-slice.sh T21         # acceptance test row
.agents/skills/spec-navigator/scripts/spec-slice.sh D5          # Decision Register row
.agents/skills/spec-navigator/scripts/spec-slice.sh wb-1        # case and zero-padding are normalized
.agents/skills/spec-navigator/scripts/spec-slice.sh prd:387-411 # line range, capped at 80 lines
.agents/skills/spec-navigator/scripts/spec-slice.sh -s "Conflict classes"   # one section by heading prefix
.agents/skills/spec-navigator/scripts/spec-slice.sh -g "40001"  # grep both docs, lines truncated
.agents/skills/spec-navigator/scripts/spec-slice.sh --toc       # all headings with line numbers
```

Exit codes: `0` found, `1` nothing found, `2` bad input.

## Choosing what to fetch

1. Know the ID? Fetch it directly. The "cited by" list shows which tests and
   requirements depend on it, so you rarely need a second lookup.
2. Know the topic but not the ID? Read `references/doc-index.md`. It maps every
   section and ID block to line ranges. Then fetch one range.
3. Need exact wording of a term? Use `-g` with a distinctive phrase.

## Rules

- Quote requirement IDs in code comments, tests, and commit messages, for example
  `// INV-27: revising a claim flags its relationships`. Do not paste spec prose.
- INV-1, INV-9, INV-16, INV-18, INV-21 and INV-26 are explicitly defined in
  `docs/invariants.md`; INV-4 and INV-27..30 are defined in the research reference.
  Other INV meanings in `references/doc-index.md` remain inferred from citations.
- Treat the PRD as authoritative for MVP scope and the research reference as
  authoritative for architecture. If they disagree, report the conflict and ask
  before acting.
- Do not edit anything under `docs/` unless the user explicitly asks.
- If the docs change, line numbers drift. Re-run `--toc` and update
  `references/doc-index.md` in the same change.
