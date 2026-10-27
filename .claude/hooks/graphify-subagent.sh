#!/bin/sh
# SubagentStart hook: make every subagent orient with Graphify (AGENTS.md "Always").
cat <<'EOF'
{"hookSpecificOutput":{"hookEventName":"SubagentStart","additionalContext":"cboard rule (AGENTS.md): before grepping or reading code, run `graphify query \"<your task>\" --budget 800` (skip only if graphify-out/graph.json is missing, and say so). Use returned src= paths for targeted reads and verify against source. Begin your final reply with a one-line Graphify receipt: query run, useful src= paths, or 'graph absent/stale' plus the fallback used. If you changed code files, run `graphify update . --no-cluster` before replying (a hook also runs it when you stop)."}}
EOF
