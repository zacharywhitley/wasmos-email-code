#!/usr/bin/env bash
# Shrink a core-wasm module in-place with binaryen's `wasm-opt -Oz`.
#
# Mirrors the wasm-opt block in `scripts/build-wasmos-init.sh` so every
# shippable core-wasm artifact gets the same treatment:
#
#   * `-Oz`                       — smallest LLVM output
#   * `--enable-bulk-memory`      — rustc emits memory.copy/fill by
#                                   default since ~1.82; wasm-opt needs
#                                   the feature enabled explicitly to
#                                   accept the instructions the input
#                                   already contains
#   * `--strip-debug`             — DWARF sections
#   * `--strip-producers`         — `producers` custom section (build
#                                   toolchain provenance)
#   * `--strip-target-features`   — `target_features` custom section
#
# Custom sections carrying application-level metadata (e.g.
# `wasmos-provider-manifest`) are preserved — only the three sections
# listed above are stripped.
#
# `wasm-opt` cannot parse wasm *components* — binaryen tracks this in
# WebAssembly/binaryen#6728. This script is for core modules only; the
# caller decides whether to wasm-opt before `wasm-tools component new`
# (works) or skip it because the output is already a wrapped component
# (e.g. cargo-component builds — the `wasm-release` cargo profile alone
# is the shave in that case).
#
# Usage:
#   scripts/wasm-opt-shrink.sh path/to/module.wasm
#
# The optimized bytes are written back to the same path. If wasm-opt is
# not on PATH the file is left untouched and a note is printed — CI
# environments without binaryen still produce a valid (just larger)
# artifact.

set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo "usage: $0 <path-to-core-wasm>" >&2
    exit 1
fi

WASM_PATH="$1"

if [[ ! -f "${WASM_PATH}" ]]; then
    echo "error: file not found: ${WASM_PATH}" >&2
    exit 1
fi

BEFORE="$(wc -c < "${WASM_PATH}" | tr -d ' ')"

if ! command -v wasm-opt >/dev/null 2>&1; then
    echo "[wasm-opt-shrink] wasm-opt not on PATH — leaving ${WASM_PATH} as-is (${BEFORE} bytes)"
    exit 0
fi

TMP_OUT="${WASM_PATH}.wasm-opt.tmp"
trap 'rm -f "${TMP_OUT}"' EXIT

wasm-opt \
    -Oz \
    --enable-bulk-memory \
    --strip-debug \
    --strip-producers \
    --strip-target-features \
    -o "${TMP_OUT}" \
    "${WASM_PATH}"

mv "${TMP_OUT}" "${WASM_PATH}"

AFTER="$(wc -c < "${WASM_PATH}" | tr -d ' ')"
SHAVED="$(( BEFORE - AFTER ))"
if [[ ${BEFORE} -gt 0 ]]; then
    PCT="$(( SHAVED * 100 / BEFORE ))"
else
    PCT=0
fi
echo "[wasm-opt-shrink] ${WASM_PATH}: ${BEFORE} → ${AFTER} bytes (-${SHAVED}, -${PCT}%)"
