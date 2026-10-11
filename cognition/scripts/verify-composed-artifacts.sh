#!/usr/bin/env bash
# Static-verification sweep for every browser-composed .wit-composed.wasm.
#
# For each artifact:
#   1. `wasm-tools validate`     — the component binary is well-formed
#   2. `wasm-tools component wit` — the WIT surface parses + prints clean
#   3. Imports audit — only wasmos:browser/* + capability-specific host:*
#                       imports should remain; wasi:* in composed form is
#                       the exception (filesystem/clocks/io satisfied in-
#                       composition by the wasi-browser-* set)
#
# Doesn't exercise runtime inference (that needs a browser + models).
# Catches wiring-level regressions compile-time + typescript checks
# miss: broken exports, dropped resources, wrong imports surviving the
# compose, etc.
#
# Usage: bash scripts/verify-composed-artifacts.sh
#
# Exit code 0 iff every artifact passes all three gates.

set -uo pipefail

cd "$(dirname "$0")/.."

PASS=0
FAIL=0
FAILED_LIST=()

for wasm in web/public/runtime/*.wit-composed.wasm; do
    name=$(basename "$wasm" .wit-composed.wasm)
    ok=1
    # Gate 1: validate.
    if ! wasm-tools validate "$wasm" >/dev/null 2>&1; then
        echo "✗ $name: wasm-tools validate failed"
        ok=0
    fi
    # Gate 2: WIT prints.
    if ! wasm-tools component wit "$wasm" >/dev/null 2>&1; then
        echo "✗ $name: wasm-tools component wit failed"
        ok=0
    fi
    # Gate 3: imports audit — flag any remaining wasi:cli/filesystem/io
    # that should've been satisfied in-composition.
    #
    # Exemption for cactus-port stub-tier lanes (needle-vlm,
    # needle-tool-call): the in-tree cactus satisfier is stub-mode
    # (W5 default), so its WIT body imports but doesn't absorb
    # wasi:cli/{stdin,stdout,stderr,terminal-*}; the vendored
    # Cactus needle.component.wasm absorbs them because the C++
    # engine inside pulls them to its own emscripten stubs.
    # These transitional imports will disappear once
    # `--features cactus` wires the real engine (see
    # docs/cactus-engine-port-plan-2026-10-09.md §W5).
    wit=$(wasm-tools component wit "$wasm" 2>/dev/null || true)
    case "$name" in
        whistle|needle-vlm|needle-tool-call)
            bad=$(echo "$wit" | grep -E '^  import wasi:filesystem' | head -3)
            ;;
        *)
            bad=$(echo "$wit" | grep -E '^  import wasi:(cli|filesystem)' | head -3)
            ;;
    esac
    if [ -n "$bad" ]; then
        echo "⚠ $name: unresolved wasi:cli/filesystem imports — probably a browser-compose regression:"
        echo "$bad" | sed 's/^/    /'
        ok=0
    fi
    if [ "$ok" = "1" ]; then
        echo "✓ $name"
        PASS=$((PASS + 1))
    else
        FAIL=$((FAIL + 1))
        FAILED_LIST+=("$name")
    fi
done

echo
echo "==> $PASS pass / $FAIL fail"
if [ "$FAIL" -gt 0 ]; then
    echo "failed: ${FAILED_LIST[*]}"
    exit 1
fi
