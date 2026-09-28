#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 72 — flip GitHub Actions back ON when going public.
#
# While private, workflows live in .github/workflows.disabled/ so
# GitHub never scans them (sibling directory to .github/workflows/ —
# GitHub only scans the latter). This script moves them back and
# commits the rename.
#
# Usage:
#   scripts/gh-actions-enable.sh          # move + stage
#   scripts/gh-actions-enable.sh --commit # move + stage + commit

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

if [[ ! -d ".github/workflows.disabled" ]]; then
    echo "[enable] .github/workflows.disabled/ not present — already enabled?" >&2
    exit 1
fi
if [[ -d ".github/workflows" ]]; then
    echo "[enable] .github/workflows/ already exists — merge conflict?" >&2
    exit 1
fi

git mv .github/workflows.disabled .github/workflows
echo "[enable] moved .github/workflows.disabled → .github/workflows"

# Also swap the act wrapper's default source dir. The wrapper
# already handles fallback (points at .github/workflows when
# .github/workflows.disabled is absent), so nothing to edit —
# just note it in the commit message.

if [[ "${1:-}" == "--commit" ]]; then
    git commit -m "chore: re-enable GitHub Actions

Repo is now public — flip workflows back to .github/workflows/ so
GitHub picks them up. The M72 act-local wrapper falls back to this
directory automatically." 2>&1 | tail -3
fi

echo "[enable] done"
echo ""
echo "Next steps:"
echo "  * Delete scripts/gh-actions-enable.sh (one-shot)"
echo "  * Remove .actrc + scripts/act-local.sh if act is no longer needed"
echo "  * Or keep both for local pre-push CI runs"
