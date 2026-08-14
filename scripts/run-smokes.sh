#!/usr/bin/env bash
# run-smokes.sh — regression net for the two Node-hosted smoke boots that
# exercise the runtime-guest wire path outside a browser:
#
#   1. packages/dataset-ducklink/scripts/smoke-boot.mjs
#      Boots the shipped ducklink_core.wasm through @tegmentum/wasmos-browser
#      + @wasmos/runtime-guest-bridge and runs `SELECT 1`. Success = the
#      script prints `SELECT 1 -> ok` and exits 0.
#
#   2. packages/host-component/scripts/smoke-boot.mjs
#      Loads the packed js-host-log portable-wasm adapter through
#      loadHostComponent() and invokes its first exported method.
#      Success = the script prints `write -> ok` and exits 0.
#
# Each smoke owns its own exit-code contract (see the header comment in
# each script). This wrapper aggregates them:
#
#   exit 0  — every smoke either PASSED (exit 0) or SKIPPED (exit 77
#             because a required artifact — sibling wasm, dist bundle,
#             packed manifest — is not on disk in this environment).
#   exit 1  — at least one smoke FAILED (any non-0, non-77 exit). The
#             wrapper names each failing smoke and its exit code so the
#             CI log points straight at the regression.
#
# Zero dependencies beyond bash + coreutils + node. Safe to invoke
# locally (`pnpm smoke` / `just smoke`) or from CI
# (.github/workflows/smoke-boot.yml).
#
# The wrapper does NOT install pnpm deps or run `pnpm -r build` — that's
# the caller's responsibility. When artifacts are missing the wrapper
# skips cleanly rather than failing, so a bare `bash scripts/run-smokes.sh`
# on a fresh clone reports "all skipped" with instructions rather than
# blowing up on a resolve error.
#
# Sibling wrapper: scripts/run-browser-smoke.sh boots the vela-dashboard
# dev server + Playwright's headless Chromium and runs the
# examples/vela-dashboard/scripts/browser-boot-probe.mjs probe — the
# browser-layer smoke this Node wrapper does not exercise. Same exit-
# code contract (0/77/other). Invoke via `pnpm smoke:browser` or the
# `browser-smoke` job in .github/workflows/smoke-boot.yml. Kept in a
# separate wrapper because Playwright + Chromium install (~150 MB, 2–3
# min) is not worth paying on every PR — the browser smoke runs on
# push-to-main, nightly, and on-demand instead.

set -uo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

passed=0
skipped=0
failed=0
declare -a failure_lines=()
declare -a skip_reasons=()

run_smoke() {
    local name="$1"
    local script="$2"

    if [ ! -f "$script" ]; then
        echo "SKIP  $name — smoke script not found at $script"
        skipped=$((skipped + 1))
        skip_reasons+=("$name: script missing ($script)")
        return
    fi

    echo
    echo "--- $name : $script ---"
    local start end rc
    start=$(date +%s)
    node "$script"
    rc=$?
    end=$(date +%s)
    local dur=$((end - start))

    case "$rc" in
        0)
            echo "PASS  $name (${dur}s)"
            passed=$((passed + 1))
            ;;
        77)
            echo "SKIP  $name — smoke reported missing artifact(s) (exit 77, ${dur}s)"
            skipped=$((skipped + 1))
            skip_reasons+=("$name: exit 77 (missing artifact — see log above)")
            ;;
        *)
            echo "FAIL  $name — exit $rc (${dur}s)"
            failed=$((failed + 1))
            failure_lines+=("$name (exit $rc)")
            ;;
    esac
}

echo "=== elena-wasm smoke boots ==="

run_smoke "dataset-ducklink" \
    "packages/dataset-ducklink/scripts/smoke-boot.mjs"

run_smoke "host-component" \
    "packages/host-component/scripts/smoke-boot.mjs"

echo
echo "=== summary: passed=$passed skipped=$skipped failed=$failed ==="

if [ "$skipped" -gt 0 ]; then
    echo "Skipped smokes:"
    for r in "${skip_reasons[@]}"; do
        echo "  - $r"
    done
fi

if [ "$failed" -gt 0 ]; then
    echo "Failed smokes:"
    for f in "${failure_lines[@]}"; do
        echo "  - $f"
    done
    exit 1
fi

exit 0
