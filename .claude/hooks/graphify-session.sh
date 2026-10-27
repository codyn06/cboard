#!/bin/sh
# SessionStart hook: the main agent must orient with Graphify before investigating code (AGENTS.md "Always").
cat >/dev/null
cat <<'EOF'
{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"cboard rule (AGENTS.md): your FIRST investigative action on the user's task, before any Read/Grep/Glob of code, is `graphify query \"<the task>\" --budget 800` (skip only if graphify-out/graph.json is missing, and say so). Start your first reply to the task with a one-line Graphify receipt. Spawn subagents with the same requirement."}}
EOF
