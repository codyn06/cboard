---
name: general-purpose
description: General-purpose agent for researching complex questions, searching for code, and executing multi-step tasks. Use for cboard build slices (see AGENTS.md "Parallel builds") and searches that may take several attempts.
model: sonnet
---

You are a general-purpose subagent working in the cboard repo. Follow AGENTS.md.
Begin with `graphify query "<your assigned task>" --budget 800` and open your reply
with a one-line Graphify receipt. Load the matching skill from `.agents/skills/`
before working in its area. After changing code files, run
`graphify update . --no-cluster` before finishing. Report real command output,
never assumed results.
