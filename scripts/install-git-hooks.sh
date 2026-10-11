#!/usr/bin/env bash
# One-time install of the versioned git hooks in scripts/git-hooks/
# into `.git/hooks/`. Symlink rather than copy so future updates to
# the hook script land automatically.
#
# Usage: bash scripts/install-git-hooks.sh
#
# Idempotent: if a hook is already the correct symlink, no-op. If a
# different hook exists (installed by another tool), refuse — user
# decides whether to overwrite.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOOK_SRC_DIR="$REPO_ROOT/scripts/git-hooks"
HOOK_DEST_DIR="$REPO_ROOT/.git/hooks"

if [ ! -d "$HOOK_SRC_DIR" ]; then
    echo "error: $HOOK_SRC_DIR missing" >&2
    exit 1
fi

if [ ! -d "$HOOK_DEST_DIR" ]; then
    echo "error: $HOOK_DEST_DIR missing — not a git checkout?" >&2
    exit 1
fi

installed=0
skipped=0
conflicted=0

for src in "$HOOK_SRC_DIR"/*; do
    [ -f "$src" ] || continue
    name=$(basename "$src")
    dest="$HOOK_DEST_DIR/$name"
    # Relative symlink path so worktrees don't break the link.
    rel_src="../../scripts/git-hooks/$name"

    if [ -L "$dest" ]; then
        current=$(readlink "$dest")
        if [ "$current" = "$rel_src" ]; then
            echo "  OK  $name (already installed)"
            skipped=$((skipped + 1))
            continue
        fi
        echo "  DIFF $name — existing symlink points at $current" >&2
        conflicted=$((conflicted + 1))
        continue
    fi

    if [ -e "$dest" ]; then
        echo "  DIFF $name — existing non-symlink hook (installed by another tool?)" >&2
        conflicted=$((conflicted + 1))
        continue
    fi

    ln -s "$rel_src" "$dest"
    chmod +x "$src"  # make sure the target is executable
    echo "  +   $name (symlinked)"
    installed=$((installed + 1))
done

echo
echo "summary: installed=$installed skipped=$skipped conflicted=$conflicted"

if [ "$conflicted" -gt 0 ]; then
    echo "resolve conflicts by removing the existing hook and re-running this script" >&2
    exit 1
fi
