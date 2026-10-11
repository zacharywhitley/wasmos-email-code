#!/usr/bin/env bash
# ci-local.sh — thin wrapper over nektos/act.
#
# Runs one or more CI jobs from `.github/workflows/` inside a local
# Docker container, matching what GitHub-hosted `ubuntu-latest` runs.
# Loads defaults from `.actrc` at the repo root; this wrapper only
# adds the ergonomic commands most contributors want.
#
# Usage:
#
#   scripts/ci-local.sh test              # run the `test` job
#   scripts/ci-local.sh wit-check         # run the `wit-check` job
#   scripts/ci-local.sh list              # list jobs the workflow defines
#   scripts/ci-local.sh dry               # print the plan without running
#   scripts/ci-local.sh clean             # remove reused act containers
#   scripts/ci-local.sh <act-args...>     # anything else forwards to act
#
# See docs/ci-local.md for the full walkthrough.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "${repo_root}"

if ! command -v act >/dev/null 2>&1; then
    cat >&2 <<'MSG'
ci-local: act not on PATH.

Install via:
    brew install act

Then re-run.  See docs/ci-local.md for full setup notes.
MSG
    exit 1
fi

if ! docker info >/dev/null 2>&1; then
    cat >&2 <<'MSG'
ci-local: Docker daemon not reachable.

act needs a running Docker daemon.  Start Docker Desktop (or
`colima start` if you use colima) and re-run.
MSG
    exit 1
fi

cmd="${1:-help}"
shift || true

case "${cmd}" in
    help|-h|--help)
        sed -n '2,20p' "$0"
        ;;
    list)
        exec act --list "$@"
        ;;
    dry)
        exec act --dryrun "$@"
        ;;
    clean)
        # act reuses containers named `act-*` under Docker; nuke them
        # so the next run rebuilds from scratch.
        echo "removing reused act containers..."
        docker ps -a --filter "name=^act-" --format '{{.ID}}' \
            | xargs -r docker rm -f
        echo "done"
        ;;
    test|wit-check|build-wasm|build-llm-piper-phase2-wasm|browser-build|test-with-models|build-litert-wasm|build-artifact-service-smoke|aggregator|visibility-gate)
        # Named-job shortcut — matches a job in ci.yml or
        # bench-mobilenetv2.yml.  act's `-j` flag selects one job.
        exec act -j "${cmd}" "$@"
        ;;
    *)
        # Forward everything else to act verbatim.  `scripts/ci-local.sh
        # push -j test` still works, for example.
        exec act "${cmd}" "$@"
        ;;
esac
