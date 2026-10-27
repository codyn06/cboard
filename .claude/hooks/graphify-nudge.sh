#!/bin/sh
# PreToolUse hook (Grep|Glob): mid-session reminder to use Graphify for navigation.
# Applies to the main agent and subagents. Throttled to once per 10 minutes per agent.
input=$(cat)
key=$(printf '%s' "$input" | tr -d '\n' | grep -o '"\(session_id\|agent_id\)": *"[^"]*"' | tr -c 'A-Za-z0-9\n' '_' | tr -d '\n')
marker="${TMPDIR:-/tmp}/graphify-nudge-${key:-default}"
if [ -f "$marker" ] && [ -z "$(find "$marker" -mmin +10 2>/dev/null)" ]; then
  exit 0
fi
: > "$marker"
cat <<'EOF'
{"hookSpecificOutput":{"hookEventName":"PreToolUse","additionalContext":"Graphify reminder (AGENTS.md): for a new question about architecture, symbols, or file relationships, run `graphify query \"<question>\" --budget 800` (or `graphify explain`/`path`) before further Grep/Glob sweeps. Plain Grep is fine for an exact string you already know. If the graph is missing or stale, say so and continue."}}
EOF
