#!/usr/bin/env bash
# Verify that the current four-repo state matches a target
# per-provider pin manifest produced by
# `scripts/lib/runtime-pin-manifest.sh`.
#
# Usage:
#   scripts/verify-runtime-pin.sh <path-to-pin.json>
#
# Exit codes:
#   0 — every SHA matches (dirty bits are advisory, not a failure)
#   1 — SHA mismatch (rollback needed)
#   2 — bad invocation / pin file unreadable
#
# Complements the pin-manifest stamping added in
# `docs/option-e-multi-repo-baseline.md` §4 item 3. Enables the
# roll-back rehearsal called out as item 4 — pick a saved
# `<provider>.pin.json` from a prior bench artifact, run this
# script, `git checkout` any SHA that flags, recompose, verify.
set -euo pipefail

if [ "$#" -ne 1 ]; then
    echo "usage: $0 <path-to-provider.pin.json>" >&2
    exit 2
fi

PIN="$1"
if [ ! -f "$PIN" ]; then
    echo "error: pin file not found: $PIN" >&2
    exit 2
fi

if ! command -v python3 >/dev/null 2>&1; then
    echo "error: python3 required for JSON parsing" >&2
    exit 2
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WIT_JS_BINDGEN_ROOT="${WIT_JS_BINDGEN_ROOT:-$HOME/git/wit-js-bindgen}"
WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"

# Extract each expected SHA from the manifest.
read -r COG_EXP WJB_EXP WCM_EXP ORT_EXP < <(python3 -c "
import json, sys
d = json.load(open('$PIN'))
print(d['cognition']['sha'],
      d['wit_js_bindgen']['sha'],
      d['wasm_cm']['sha'],
      d['onnxruntime_wasm']['sha'])
")

current_sha() {
    local dir="$1"
    if [ ! -d "$dir/.git" ] && [ ! -f "$dir/.git" ]; then
        printf 'no-repo'
        return
    fi
    (cd "$dir" && git rev-parse HEAD 2>/dev/null) || printf 'unknown'
}

COG_CUR="$(current_sha "$ROOT")"
WJB_CUR="$(current_sha "$WIT_JS_BINDGEN_ROOT")"
WCM_CUR="$(current_sha "$WASM_CM_ROOT")"
ORT_CUR="$(current_sha "$ORT_WASM_ROOT")"

status=0
compare() {
    local label="$1" want="$2" have="$3" root="$4"
    if [ "$want" = "$have" ]; then
        printf 'ok   %-20s %s\n' "$label" "$have"
    else
        printf 'MISS %-20s want=%s\n     %-20s have=%s\n' \
            "$label" "$want" "$label" "$have"
        printf '     %-20s rollback: (cd %s && git checkout %s)\n' \
            "$label" "$root" "$want"
        status=1
    fi
}

echo "=== verify-runtime-pin ==="
echo "pin file: $PIN"
echo
compare "cognition"        "$COG_EXP" "$COG_CUR" "$ROOT"
compare "wit_js_bindgen"   "$WJB_EXP" "$WJB_CUR" "$WIT_JS_BINDGEN_ROOT"
compare "wasm_cm"          "$WCM_EXP" "$WCM_CUR" "$WASM_CM_ROOT"
compare "onnxruntime_wasm" "$ORT_EXP" "$ORT_CUR" "$ORT_WASM_ROOT"

echo
if [ "$status" -eq 0 ]; then
    echo "all four SHAs match — safe to recompose against this pin."
else
    echo "some SHAs diverged — run the rollback lines above, then recompose."
fi
exit "$status"
