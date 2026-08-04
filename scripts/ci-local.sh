#!/usr/bin/env bash
# Run the GitHub Actions CI pipeline locally via `nektos/act`.
#
# Usage:
#   scripts/ci-local.sh                # all jobs
#   scripts/ci-local.sh -j build-native  # one job
#   scripts/ci-local.sh --list           # list jobs
#
# Prereqs:
#   - act (brew install act)
#   - a container runtime (colima is running here; DOCKER_HOST is set below
#     to the colima socket if a `docker` binary isn't on PATH already)
#
# The workflow's `if:` guards (skip on private repo) are bypassed here by
# firing `workflow_dispatch`, which always runs. `act` needs sibling
# checkouts of the ZeroFS/slatedb forks; those live at ~/git/{ZeroFS,slatedb}
# on the primary dev box and are mounted into the container as artifacts.

set -euo pipefail

cd "$(dirname "$0")/.."

# Point `act` at colima's docker socket when a plain `docker` binary is
# missing (i.e. it's shimmed as `/opt/homebrew/opt/docker/bin/docker` on macOS
# via `brew install docker` but not linked into /opt/homebrew/bin because
# the Docker Desktop-style formula clash is avoided).
if ! command -v docker >/dev/null 2>&1; then
    if [ -S "$HOME/.colima/default/docker.sock" ]; then
        export DOCKER_HOST="unix://$HOME/.colima/default/docker.sock"
    fi
    if [ -x /opt/homebrew/opt/docker/bin/docker ]; then
        export PATH="/opt/homebrew/opt/docker/bin:$PATH"
    fi
fi

# workflow_dispatch bypasses the `if: !private` guards on every job, so this
# always fires regardless of the repo's visibility state.
exec act workflow_dispatch "$@"
