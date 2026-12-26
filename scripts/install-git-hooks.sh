#!/bin/sh
# One-time per-clone setup: point git at the versioned hooks in .githooks/.
set -eu
cd "$(git rev-parse --show-toplevel)"

git config core.hooksPath .githooks
chmod +x .githooks/*
echo "git hooks: core.hooksPath=.githooks"
