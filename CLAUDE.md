@AGENTS.md

## Claude Code extras (optional)
- Subagents in `.claude/agents/`: `doc-librarian` (haiku, cheap spec lookups) and `invariant-auditor` (sonnet, read-only review against INV-*/T*).
- Skills: `.claude/skills` links to `.agents/skills`. If it is missing, run `sh scripts/install-git-hooks.sh`.
- Parallel builds (see AGENTS.md): launch all `general-purpose` subagents in one message so they run concurrently. Use `isolation: "worktree"` if slices could touch the same files. Run `invariant-auditor` on the merged result.
- A PreToolUse hook blocks edits to `docs/` unless `ALLOW_SPEC_EDIT=1` is set.
