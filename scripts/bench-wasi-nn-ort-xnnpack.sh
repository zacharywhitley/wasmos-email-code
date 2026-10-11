#!/usr/bin/env bash
# Wrapper over bench-wasi-nn-ort-webgpu.sh that runs against a
# distinct composed adopt artifact built from the xnnpack-variant
# ORT-wasm binary (link.sh --with-ep --with-xnnpack-ep against
# `build-wasi-sdk-xnnpack/`). Sets ORT_EP=xnnpack in the guest env so
# host_onnx_runtime_impl.cc's session::load dispatches to the XNNPACK
# EP instead of browser-webgpu.
#
# ## Why a separate composed artifact
#
# The xnnpack-variant ORT libs are compiled with
# EXTENDED_MINIMAL_BUILD=ON + USE_XNNPACK=ON, which changes the
# SessionState code paths enough that the browser-webgpu EP trips
# a wasm memory OOB in `SessionState::SessionState` /
# `BrowserWebGpuAllocator` on this binary — while the same binary's
# XNNPACK path works cleanly. Rather than block on that ORT-side
# interaction, cognition composes two artifacts:
#
#   * `wasi-nn-ort-smoke.runtime.wasm`         — reference
#     `build-wasi-sdk/link/onnxruntime-wasi.component.wasm`; drives
#     the `wasi-nn-ort-webgpu` aggregator row.
#   * `wasi-nn-ort-xnnpack-smoke.runtime.wasm` — xnnpack-variant
#     `build-wasi-sdk-xnnpack/link/onnxruntime-wasi.component.wasm`;
#     drives the `wasi-nn-ort-xnnpack` aggregator row.
#
# Full trace: docs/upstream/ort-xnnpack-wasi-build-blocker.md.
#
# ## Runtime-guest
#
# Both variants share the pinned cc152c0-build runtime-guest at
# `web/public/runtime/wasmcm_runtime_guest.wasm`. `RUNTIME_GUEST_RAW`
# defaults to the peer's `~/git/wasm-cm/target/…/*.wasm`; override
# with `WASM_CM_ROOT` or `RUNTIME_GUEST_RAW` when peer's HEAD has
# drifted from the pin.
#
# ## Recompose gate
#
# If the xnnpack-variant composed artifact is missing OR older than
# either the xnnpack-tree ORT binary or the smoke crate source, this
# script recomposes it lazily before dispatching. `INFLECT_SKIP_COMPOSE=1`
# skips the recompose (useful for repeat bench runs).

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
ORT_XNNPACK_BINARY="${ORT_XNNPACK_BINARY:-$ORT_WASM_ROOT/build-wasi-sdk-xnnpack/link/onnxruntime-wasi.component.wasm}"
COMPOSED_NAME="wasi-nn-ort-xnnpack-smoke.runtime.wasm"
COMPOSED_PATH="$ROOT/web/public/runtime/$COMPOSED_NAME"

need_recompose=0
if [ ! -f "$COMPOSED_PATH" ]; then
    need_recompose=1
elif [ "$ORT_XNNPACK_BINARY" -nt "$COMPOSED_PATH" ]; then
    need_recompose=1
fi

if [ "${INFLECT_SKIP_COMPOSE:-0}" = "1" ]; then
    need_recompose=0
fi

if [ "$need_recompose" = "1" ]; then
    if [ ! -f "$ORT_XNNPACK_BINARY" ]; then
        echo "SKIP bench-wasi-nn-ort-xnnpack: xnnpack-variant ORT binary not built" >&2
        echo "     expected: $ORT_XNNPACK_BINARY" >&2
        echo "     build:    (cd ~/git/onnxruntime-wasm && bash link.sh --with-ep --with-xnnpack-ep)" >&2
        echo "     override: ORT_XNNPACK_BINARY=<path>" >&2
        exit 0
    fi
    echo "==> [xnnpack] recompose adopt artifact ($COMPOSED_NAME)"
    # `WASM_CM_ROOT` stays on peer's tree so `wasmcm-transpile` is
    # picked up from there. `RUNTIME_GUEST_RAW` overrides only the
    # runtime-guest wasm — point it at the pinned cc152c0 worktree
    # build if available (matches web/scripts/vendored-binaries.json
    # SHA=29897f1a…), else fall back to whatever WASM_CM_ROOT has.
    RUNTIME_GUEST_PINNED="${HOME}/git/wasm-cm-cc152c0/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm"
    RUNTIME_GUEST_ARG=""
    if [ -z "${RUNTIME_GUEST_RAW:-}" ] && [ -f "$RUNTIME_GUEST_PINNED" ]; then
        RUNTIME_GUEST_ARG="RUNTIME_GUEST_RAW=$RUNTIME_GUEST_PINNED"
    fi
    env $RUNTIME_GUEST_ARG ORT_WASM_RT="$ORT_XNNPACK_BINARY" \
        bash "$ROOT/scripts/compose-runtime.sh" --provider=wasi-nn-ort-webgpu
    env $RUNTIME_GUEST_ARG ORT_WASM_RT="$ORT_XNNPACK_BINARY" \
        bash "$ROOT/scripts/compose-wasi-nn-ort-smoke.sh" --variant=xnnpack
fi

# In-guest EP flip.
export ORT_EP=xnnpack

# Distinct aggregator row identity.
export WASI_NN_ORT_PROVIDER_TAG=wasi-nn-ort-xnnpack

# Point the underlying bench harness at the xnnpack-variant composed.
export WASI_NN_ORT_COMPOSED_NAME="$COMPOSED_NAME"

# EP-registration gate: this wrapper only makes sense when XNNPACK
# actually registers. Any other value on the BENCH: line is a bug
# somewhere in the wasi-rs / runtime-guest / ORT-wasm chain and
# should surface as a hard failure rather than a "silently reports
# CPU-fallback numbers with the xnnpack tag" false-signal. See
# `docs/bench-ort-adopt-howto.md` "Guest telemetry channel" for the
# provenance.
export INFLECT_ORT_ASSERT_EP=xnnpack

exec bash "$ROOT/scripts/bench-wasi-nn-ort-webgpu.sh" "$@"
