#!/usr/bin/env bash
# scripts/substrate-check.sh — surface the current substrate
# staging state so operators know exactly what step of
# `docs/substrate-runbook.md` remains.
#
# Modes:
#   all       (default) check every layer
#   weights   check only weight-bundle staging
#   datasets  check only benchmark-dataset staging
#   composed  check only composed wasms
#
# Env knobs — same as scripts/compose-substrate.sh and
# scripts/stage-benchmark-datasets.sh.
#
# Non-zero exit when any layer is not fully staged.

set -uo pipefail

MODE="${1:-all}"
DATA_ROOT="${DATA_ROOT:-$HOME/data}"
DIST="${DIST:-$(pwd)/dist}"
TARGET="${TARGET:-target/wasm32-wasip1/release}"

# shellcheck source=./lib/default-bundles.sh
. "$(dirname "$0")/lib/default-bundles.sh"

any_missing=0

check_bundles() {
    echo ""
    echo "=== weight bundles ==="
    echo "  root: cognition-hf's local cache (typically ~/.cache/huggingface via Xet)"
    for cap in $(default_bundles_list); do
        repo=$(default_bundle_repo "$cap" 2>/dev/null || true)
        lic=$(default_bundle_license "$cap" 2>/dev/null || true)
        printf "  %-24s %-12s %s\n" "$cap" "$lic" "$repo"
    done
    echo ""
    echo "  presence check requires the operator to run"
    echo "  'cognition-hf plan <repo>' per capability; see"
    echo "  docs/substrate-runbook.md §1."
    return 0
}

check_datasets() {
    echo ""
    echo "=== benchmark datasets ==="
    if [ -x "$(dirname "$0")/stage-benchmark-datasets.sh" ]; then
        DATA_ROOT="$DATA_ROOT" \
            "$(dirname "$0")/stage-benchmark-datasets.sh" --check 2>&1 | \
            sed -n 's/^/  /p'
        if ! DATA_ROOT="$DATA_ROOT" "$(dirname "$0")/stage-benchmark-datasets.sh" --check > /dev/null 2>&1; then
            any_missing=1
        fi
    else
        echo "  stage-benchmark-datasets.sh missing"
        any_missing=1
    fi
}

check_composed() {
    echo ""
    echo "=== composed substrate wasms ==="
    local artifacts=(
        "segment.composed.wasm"
        "segment.sam2.composed.wasm"
        "depth.composed.wasm"
        "flow.composed.wasm"
        "regression.composed.wasm"
        "track.bytetrack.composed.wasm"
        "track.sam2-video.composed.wasm"
    )
    for a in "${artifacts[@]}"; do
        for dir in "$TARGET" "$DIST"; do
            if [ -f "$dir/$a" ]; then
                size=$(du -h "$dir/$a" 2>/dev/null | cut -f1)
                printf "  %-32s OK  %-8s (%s)\n" "$a" "$size" "$dir"
                continue 2
            fi
        done
        printf "  %-32s MISSING (looked in %s + %s)\n" "$a" "$TARGET" "$DIST"
        any_missing=1
    done
    echo ""
    echo "  build via:  scripts/compose-substrate.sh all"
}

case "$MODE" in
    all)
        check_bundles
        check_datasets
        check_composed
        ;;
    weights)   check_bundles ;;
    datasets)  check_datasets ;;
    composed)  check_composed ;;
    -h|--help|help)
        cat <<'EOF'
usage: scripts/substrate-check.sh [MODE]

Modes:
    all         check every layer (default)
    weights     check only weight-bundle staging
    datasets    check only benchmark-dataset staging
    composed    check only composed wasms

Non-zero exit when any layer isn't ready.
See docs/substrate-runbook.md for the full sequence.
EOF
        exit 0
        ;;
    *)
        echo "unknown mode: $MODE" >&2
        exit 2
        ;;
esac

echo ""
if [ "$any_missing" -eq 0 ]; then
    echo "=== substrate ready ==="
else
    echo "=== substrate not fully staged — see docs/substrate-runbook.md ==="
    exit 1
fi
