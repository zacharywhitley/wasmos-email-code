#!/usr/bin/env bash
# B.3 concrete driver — ExecuTorch satisfier lane.
#
# Sibling of scripts/compose-hand-landmark-palm-detect-litert-native.sh.
# Substitutes wasi-nn-executorch-component for
# wasi-nn-litert-component so the composed guest is satisfied by
# the shared ExecuTorch host at run time (via
# wasi-nn-native-host's `host:executorch-runtime@0.1.0` primitive)
# against a MediaPipe → ExecuTorch export of palm_detection.
#
# Enables the third model-side unblock enumerated in the B.3 status
# row of docs/framework-roadmap.md.  Runs to completion when the
# .pte export lands at
# `cognition-models/hand-landmark/palm-detect.pte` — no framework
# changes required past this compose.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

skip() { echo "SKIP compose-hand-landmark-palm-detect-executorch-native: $1" >&2; exit 0; }

[ -x "$COGNITIONC" ] || {
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) || \
        skip "cognitionc build failed"
}

echo "==> cargo component build (palm-detect-component, wasi-nn-executorch-component)"
componentize_crate palm-detect-component
componentize_crate wasi-nn-executorch-component

SMOKE="$TARGET/palm_detect_component.wasm"
SATISFIER="$TARGET/wasi_nn_executorch_component.wasm"

for f in "$SMOKE" "$SATISFIER"; do
    [ -f "$f" ] || { echo "error: missing component: $f" >&2; exit 1; }
done

# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
COMPOSED="$TARGET/hand-landmark-palm-detect-executorch-native-composed.wasm"
plan_compose_pair \
    --package cognition:hand-landmark-palm-detect-executorch@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"

echo "==> composed remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# Expected outer imports:
#   wasi:*                                    — host wasi:preview2
#   host:executorch-runtime/runtime@0.1.0     — ExecuTorch native satisfier
#   wasmos:image (optional)                   — pure-Rust preprocessing
#   tegmentum:cognition-vision/types@1.0.0    — shared vision types
UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | \
    grep -v -E "wasi:|host:executorch-runtime|wasmos:image|tegmentum:cognition-vision/types" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo "done."
