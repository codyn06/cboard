#!/bin/sh
# PreToolUse guard: block file-edit tools from writing under <repo>/docs/.
# Silent on allow. Exit 2 blocks the call and feeds stderr back to Claude.
# Override for an intentional spec edit: ALLOW_SPEC_EDIT=1.
[ "${ALLOW_SPEC_EDIT:-0}" = "1" ] && exit 0

input=$(cat)
path=$(printf '%s' "$input" | grep -o -E '"(file_path|notebook_path)"[[:space:]]*:[[:space:]]*"[^"]*"' | head -n 1 | sed -E 's/.*:[[:space:]]*"([^"]*)"$/\1/')
[ -n "$path" ] || exit 0

# Lowercase, use forward slashes, and map Git Bash /c/... to c:/... so both spellings compare equal.
norm() { printf '%s' "$1" | sed 's#\\\\#/#g; s#\\#/#g' | tr '[:upper:]' '[:lower:]' | sed 's#^/\([a-z]\)/#\1:/#'; }
p=$(norm "$path")
root=$(norm "${CLAUDE_PROJECT_DIR:-$(pwd)}")

case "$p" in
  "$root"/docs/*|docs/*|./docs/*)
    echo "Blocked: docs/ holds the canonical cboard specs and is read-only for agents. Ask the user; they can rerun with ALLOW_SPEC_EDIT=1." >&2
    exit 2 ;;
esac
exit 0
