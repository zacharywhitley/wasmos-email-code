#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 72 — local CI via `act` (github.com/nektos/act).
#
# GitHub Actions is disabled while this repo is private (workflows
# moved to `.github/workflows.disabled/` — GitHub only scans
# `.github/workflows/`). This wrapper runs those workflows locally
# via act.
#
# Usage:
#   scripts/act-local.sh                       # list available workflows
#   scripts/act-local.sh -W ci.yml             # run ci.yml
#   scripts/act-local.sh -W throttle-probe.yml -j probe  # specific job
#   scripts/act-local.sh --help                # act's own help
#
# The wrapper resolves `-W <name>` to `.github/workflows.disabled/<name>`.
# Any other args pass through to act.
#
# Prerequisites:
#   * act ≥ 0.2.89 (brew install act)
#   * a container runtime — Docker Desktop, colima, orbstack, or
#     docker-machine. act will error clearly if none is running.
#
# When we go public: run `scripts/gh-actions-enable.sh` to move the
# workflows back to `.github/workflows/`. That's a one-command flip;
# no other changes needed to the workflow files themselves.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

WORKFLOWS_DIR=".github/workflows.disabled"

if [[ ! -d "$WORKFLOWS_DIR" ]]; then
    if [[ -d ".github/workflows" ]]; then
        echo "[act-local] .github/workflows/ exists — GitHub Actions is currently ENABLED." >&2
        echo "[act-local] act can still run those files. Pointing at them." >&2
        WORKFLOWS_DIR=".github/workflows"
    else
        echo "[act-local] no workflow directory found" >&2
        exit 2
    fi
fi

# Preflight: act available?
if ! command -v act >/dev/null 2>&1; then
    echo "[act-local] act not found. Install:" >&2
    echo "  brew install act    # macOS" >&2
    echo "  https://nektosact.com/installation/" >&2
    exit 2
fi

# Preflight: container runtime? Just warn — act will error clearly
# if it can't reach one, no need to duplicate that logic here.
if ! docker version >/dev/null 2>&1 && ! colima status >/dev/null 2>&1; then
    echo "[act-local] WARN: no container runtime detected (docker / colima)." >&2
    echo "[act-local]       act will fail unless one is running." >&2
    echo "[act-local]       macOS: brew install colima && colima start" >&2
    echo "[act-local]       Or: install Docker Desktop / OrbStack" >&2
fi

# If invoked with no args, list what's available.
if [[ $# -eq 0 ]]; then
    echo "[act-local] workflows in $WORKFLOWS_DIR:"
    ls -1 "$WORKFLOWS_DIR"/*.yml 2>/dev/null | while read -r wf; do
        echo "  * $(basename "$wf")"
    done
    echo ""
    echo "  Run one with:  scripts/act-local.sh -W <file>"
    echo "  List jobs:     scripts/act-local.sh -W <file> --list"
    exit 0
fi

# Resolve `-W <bare-name>` to the disabled directory. This lets the
# caller type `-W ci.yml` instead of the long path.
args=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        -W|--workflows)
            args+=("$1")
            shift
            if [[ $# -gt 0 && ! "$1" =~ ^/ && ! "$1" =~ ^\. ]]; then
                # Bare name — prefix with disabled dir.
                args+=("$WORKFLOWS_DIR/$1")
                shift
            elif [[ $# -gt 0 ]]; then
                args+=("$1")
                shift
            fi
            ;;
        *)
            args+=("$1")
            shift
            ;;
    esac
done

exec act "${args[@]}"
