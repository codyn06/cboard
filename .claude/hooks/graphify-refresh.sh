#!/bin/sh
# Stop / SubagentStop hook: refresh the Graphify code graph after an agent finishes
# (AGENTS.md "Always"). AST-only, local, no LLM. Never blocks or fails the agent.
cat >/dev/null
root="${CLAUDE_PROJECT_DIR:-.}"
[ -f "$root/graphify-out/graph.json" ] || exit 0
command -v graphify >/dev/null 2>&1 || exit 0
# Clean tree: nothing changed, so skip the refresh.
[ -n "$(git -C "$root" status --porcelain 2>/dev/null)" ] || exit 0
lock="${TMPDIR:-/tmp}/graphify-refresh.lock"
# Parallel subagents finish together; only one refresh runs, and a stale lock expires.
if ! mkdir "$lock" 2>/dev/null; then
  [ -n "$(find "$lock" -maxdepth 0 -mmin +5 2>/dev/null)" ] || exit 0
  rmdir "$lock" 2>/dev/null
  mkdir "$lock" 2>/dev/null || exit 0
fi
trap 'rmdir "$lock" 2>/dev/null' EXIT
(cd "$root" && graphify update . --no-cluster >/dev/null 2>&1) || \
  echo "graphify update failed; graph may be stale" >&2
exit 0
