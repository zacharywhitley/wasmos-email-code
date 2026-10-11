#!/usr/bin/env bash
# build-decision-guest-for-web.sh — build the composed
# decision-guest wasm and stage it under web/public/decision/
# so the DecisionRuntimePanel can `fetch('/decision/decision-
# guest.wasm')` it in dev.
#
# The guest is a wasi-p2 component exporting
# `tegmentum:cognition-decision@0.1.0#decision`.
#
# Feature lanes:
#   * default (no --lane arg) — MockDecisionModel::uniform().
#     No non-wasi imports.
#   * --lane native-head — Phase-3 reference NativeHeadStrategy
#     wrapping `open_jev::MockNativeHead::uniform`.  Also no
#     non-wasi imports; runs anywhere the mock lane runs.
#   * --lane real-backend — imports host:llama-runtime.  Needs
#     a native compose step (see decision-composed-host); NOT
#     stageable to web/public/ directly.
#
# Usage:
#   scripts/build-decision-guest-for-web.sh                  # mock, release
#   scripts/build-decision-guest-for-web.sh debug            # mock, debug
#   scripts/build-decision-guest-for-web.sh --lane native-head
#   scripts/build-decision-guest-for-web.sh --lane native-head debug
#
# Idempotent; safe to re-run.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "${repo_root}"

lane="mock"
profile="release"
while [ $# -gt 0 ]; do
    case "$1" in
        --lane) lane="$2"; shift 2 ;;
        debug|release) profile="$1"; shift ;;
        *) echo "usage: $0 [--lane mock|native-head|real-backend] [debug|release]" >&2; exit 1 ;;
    esac
done

case "${profile}" in
    debug)   cargo_flag=""; artifact_dir="target/wasm32-wasip2/debug" ;;
    release) cargo_flag="--release"; artifact_dir="target/wasm32-wasip2/release" ;;
    *) echo "profile must be debug or release, got ${profile}" >&2; exit 1 ;;
esac

case "${lane}" in
    mock)          feature_flag="" ;;
    native-head)   feature_flag="--features native-head" ;;
    real-backend)
        echo "error: --lane real-backend imports host:llama-runtime and can't ship" >&2
        echo "       directly to web/public/decision/.  Build via" >&2
        echo "       'cargo build -p cognition-decision-guest --features real-backend'" >&2
        echo "       and drive via crates/decision-composed-host/." >&2
        exit 1
        ;;
    *) echo "unknown --lane ${lane}" >&2; exit 1 ;;
esac

echo "==> Building cognition-decision-guest (${profile}, lane=${lane}) for wasm32-wasip2..."
cargo build -p cognition-decision-guest --target wasm32-wasip2 ${cargo_flag} ${feature_flag}

src="${repo_root}/${artifact_dir}/cognition_decision_guest.wasm"
if [[ ! -f "${src}" ]]; then
    echo "missing expected artifact ${src}" >&2
    exit 1
fi

out_dir="${repo_root}/web/public/decision"
mkdir -p "${out_dir}"

# Emit BOTH:
#   decision-guest.wasm          — legacy path, always the most-
#                                  recently-built lane; kept for
#                                  DecisionRuntimePanel back-compat.
#   decision-guest-<lane>.wasm   — per-lane path; the panel probes
#                                  each and shows a lane picker
#                                  when more than one is present.
out_legacy="${out_dir}/decision-guest.wasm"
out_lane="${out_dir}/decision-guest-${lane}.wasm"
cp "${src}" "${out_legacy}"
cp "${src}" "${out_lane}"

size=$(wc -c < "${out_lane}" | tr -d ' ')
echo "==> Copied ${out_lane} (${size} bytes)"
echo "==> Copied ${out_legacy} (alias for latest build)"

# The guest is a component (wasm-tools magic 0d 00 01 00),
# not a core module.  Vanilla `WebAssembly.compile` rejects
# components — we need the wit-js-bindgen transpile output
# so the browser gets a self-instantiating .mjs that embeds
# every core module and wires the imports itself.
#
# The transpiled `.mjs` lives next to the wasm at
# `/decision/decision-guest.mjs`; a caller does
# `const m = await import('/decision/decision-guest.mjs');
# await m.instantiate({});` to get the export bag.
if ! command -v wit-js-bindgen >/dev/null 2>&1; then
    echo "==> wit-js-bindgen not on PATH; skipping transpile step." >&2
    echo "==> Install from https://github.com/tegmentum/wit-js-bindgen and re-run" >&2
    echo "==> to produce web/public/decision/decision-guest.mjs." >&2
    exit 0
fi

mjs_out="${out_dir}/decision-guest.mjs"
mjs_out_lane="${out_dir}/decision-guest-${lane}.mjs"
echo "==> Transpiling component → self-instantiating mjs..."
wit-js-bindgen transpile \
    --out "${mjs_out}" \
    "${out_legacy}"
cp "${mjs_out}" "${mjs_out_lane}"
echo "==> Wrote ${mjs_out} (+ ${mjs_out_lane})"
echo "==> DecisionRuntimePanel imports /decision/decision-guest.mjs"
