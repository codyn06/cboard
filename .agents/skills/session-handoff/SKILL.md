---
name: session-handoff
description: Update the shared cross-agent state file .agents/STATE.md. Run only when explicitly invoked ($session-handoff, /session-handoff, or "hand off" / "update state") at the end of a session or before switching to another coding agent. Do not run automatically, mid-task, or for questions that change nothing.
---

# Session handoff

`.agents/STATE.md` is the only shared memory between Claude Code, Codex, Cursor,
Copilot, Gemini, Windsurf, and OpenCode sessions. Every agent reads it at
session start. Keep it accurate, short, and free of anything derivable from git.

## Steps

1. Gather facts. Do not rely on recollection alone:
   - `git status --short` and `git log --oneline -10` show what actually changed.
   - Run the test command named in `STATE.md`, if one exists, and record the
     real result. If you did not run it, write "not run".
2. Rewrite `.agents/STATE.md` in place using the template below. Replace stale
   lines instead of appending history. Git keeps the history.
3. Hard limit: **under 60 lines**. Check with `wc -l .agents/STATE.md`. If it is
   over, cut detail from "Done this session" first.
4. Decisions: update the D1-D16 line only for decisions the **user** settled. An
   agent must never mark a decision Settled on its own. Record the user's choice
   and date.
5. Show the user the diff of `STATE.md`. Do not commit unless asked.

## Template

```markdown
# cboard shared state
Updated: YYYY-MM-DD by <agent name> · Branch: <branch> · Last commit: <sha short>

## Phase
<Phase n: name> (see release plan, docs/cboard_prd.md 445-452)

## Active work
- Goal: <one line>
- Requirement IDs in play: <WB-01, INV-27, T6, ...>
- Files touched: <paths>

## Status
- Done this session: <bullets, at most 5>
- Tests: <command> -> <pass/fail counts, or "not run">
- Blockers: <none | ...>

## Decision Register (research 553-575)
- Settled: <Dn: choice (date, by user)> | none
- Leaning: D1 D2 D4 D6 D11 D12 D14 D16
- Open: D3 D5 D7 D8 D9 D10 D13 D15
- Needs user input now: <Dn: question> | none

## Next step
1. <the single most useful next action, concrete enough to start cold>
2. <optional follow-up>

## Notes for the next agent
- <gotchas, half-finished edits, commands that must be re-run>
```

## Rules

- Write facts, not plans you didn't start. "Implemented X" must be true in the tree.
- Use requirement IDs instead of prose descriptions of the spec.
- Never put secrets, tokens, or personal data in `STATE.md`.
- If `STATE.md` conflicts with the code or git, trust the code and correct the file.
