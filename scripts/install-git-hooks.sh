#!/bin/sh
# One-time per-clone setup for every agent:
#  1. point git at the versioned hooks in .githooks/
#  2. link .claude/skills -> ../.agents/skills (Claude Code / VS Code discovery)
set -eu
root=$(git rev-parse --show-toplevel)
cd "$root"

git config core.hooksPath .githooks
chmod +x .githooks/* .agents/skills/*/scripts/*.sh .claude/hooks/*.sh 2>/dev/null || true
echo "git hooks: core.hooksPath=.githooks"

mkdir -p .claude
link=.claude/skills
if [ -L "$link" ] || [ -d "$link" ]; then
  echo "skills link: $link already present"
elif ln -s ../.agents/skills "$link" 2>/dev/null && [ -L "$link" ]; then
  echo "skills link: $link -> ../.agents/skills (symlink)"
else
  # Windows without Developer Mode: Git Bash ln makes a copy or fails. Use a junction.
  rm -rf "$link"
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*)
      cmd //c "mklink /J .claude\skills .agents\skills" >/dev/null
      echo "skills link: $link -> .agents/skills (directory junction)" ;;
    *) echo "skills link: could not create $link; create it manually" >&2; exit 1 ;;
  esac
fi
