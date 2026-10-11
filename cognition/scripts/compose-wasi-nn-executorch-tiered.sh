#!/usr/bin/env bash
# Compose the wasi-nn-executorch-tiered-mobilenet-smoke consumer with
# the wasi-nn-executorch-component satisfier — the composed artifact
# is the input to `crates/wasi-nn-native-host/` (extended at Phase
# 5.1 to satisfy `host:graph-loader/loader` + wire the SAME
# `SharedTvmHost` behind `host:executorch-runtime`).
#
# ── Positioning vs. `scripts/compose-wasi-nn-executorch-cpu.sh` ──────
#
# The non-tiered sibling (`compose-wasi-nn-executorch-cpu.sh`) composes
# the plain `wasi-nn-executorch-mobilenet-smoke` — the smoke reads
# `.pte` bytes via `std::fs::read` and calls
# `wasi:nn/graph::load([bytes], ...)`. This composed artifact only
# imports `host:executorch-runtime` + `wasi:*`.
#
# THIS script composes the tiered variant — the smoke reads NOTHING
# from wasi:filesystem, and instead calls
# `host:graph-loader/loader.load-into-tvm-composed(path)` to stage the
# `.pte` into a Tiered VM (tvm-wasm) region on the host, then hands
# the resulting `(handle, len)` list to `wasi:nn/graph::load` as a
# TIER header (see `docs/tvm-tiered-vm-integration-plan.md` §6.6). The
# composed artifact imports `host:executorch-runtime` +
# `host:graph-loader` + `wasi:*`.
#
# The v0.1 correctness gate (this script's raison d'être) is
# MobileNetV2 argmax=904 through the tiered wire — byte-transparency
# vs the non-tiered baseline proves the tiered encode/decode pipeline
# does not corrupt bytes. Blesses the same wire for the >4 GiB
# Llama-Q4 fixture (Phase 5.2, blocked on Phase 0 fixture generation).
#
# ── What this composes ──────────────────────────────────────────────
#
# * SMOKE:     crates/wasi-nn-executorch-tiered-mobilenet-smoke    (cdylib)
#   imports:   wasi:nn/*, wasi:cli/*, host:graph-loader/loader
#   exports:   tegmentum:wasi-nn-executorch-tiered-mobilenet-smoke/tester,
#              wasi:cli/run@0.2.3
#
# * SATISFIER: crates/wasi-nn-executorch-component                 (cdylib)
#   imports:   host:executorch-runtime/runtime@0.1.0, wasi:cli/*
#   exports:   wasi:nn/*
#
# * COMPOSED (wasmos-compose):
#   imports:   host:executorch-runtime/runtime@0.1.0,
#              host:graph-loader/loader@0.1.0,
#              wasi:cli/*
#   exports:   tester, wasi:cli/run@0.2.3

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

# ── 1. Build the tiered smoke consumer wasm ──────────────────────────
echo "==> cargo component build (wasi-nn-executorch-tiered-mobilenet-smoke)"
componentize_crate wasi-nn-executorch-tiered-mobilenet-smoke
SMOKE="$TARGET/wasi_nn_executorch_tiered_mobilenet_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: tiered smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    tiered smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# Stamp the crate source sha next to the smoke wasm — same
# stale-variant fingerprint discipline as the non-tiered sibling.
SRC_SHA_HELPER="crates/wasi-nn-executorch-tiered-mobilenet-smoke/scripts/compute-src-sha.sh"
if [ -x "$SRC_SHA_HELPER" ]; then
    SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    printf '%s\n' "$SRC_SHA" > "$SMOKE.srcsha"
    echo "    stamped src-sha: $SRC_SHA"
fi

# ── 2. Build the wasi-nn-executorch-component satisfier ──────────────
#
# Same satisfier the non-tiered sibling uses; the tiered path is
# activated at LOAD time by the TIER header the guest hands to
# `wasi:nn/graph::load`. Zero satisfier changes were required to
# support the tiered wire (see Phase 3 sub-item A in the plan doc).
echo "==> cargo component build (wasi-nn-executorch-component)"
componentize_crate wasi-nn-executorch-component
SATISFIER="$TARGET/wasi_nn_executorch_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

# plan-v1 compose (task #1164 Category B)
COMPOSED="$TARGET/inflect.composed.wasi-nn-executorch-tiered.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-executorch-tiered@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 4. Verify remaining imports ──────────────────────────────────────
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# The composed artifact must import:
#   * host:executorch-runtime@0.1.0    — session::load-by-handle(s)
#   * host:graph-loader@0.1.0          — load-into-tvm-composed
#   * wasi:*                           — filesystem/stdio/env/etc
#
# Both host:* imports are satisfied natively by wasi-nn-native-host;
# BOTH must be wired against the SAME `SharedTvmHost` — otherwise the
# handle returned by graph-loader decodes to a dead region on the
# session::load-by-handle side (silent-corruption bug the loud-fail
# discipline exists to prevent).
UNEXPECTED=$(wasm-tools component wit "$COMPOSED" \
    | grep -E "^  import" \
    | grep -v -E "wasi:|host:executorch-runtime|host:graph-loader" \
    || true)
if [ -n "$UNEXPECTED" ]; then
    echo "warning: unexpected imports remain (should only be wasi:*, host:executorch-runtime, host:graph-loader):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
fi

# Sanity check: verify BOTH host:* imports are present. The most
# common way to break the tiered wire is to accidentally drop one of
# them (e.g. by composing against a non-tiered smoke), in which case
# the tiered path silently falls back to concat-load on the .pte
# bytes and the 4 GiB ceiling comes back. Refuse to bless a compose
# that's missing either.
MISSING=""
if ! wasm-tools component wit "$COMPOSED" | grep -qE "^  import host:executorch-runtime"; then
    MISSING="$MISSING host:executorch-runtime"
fi
if ! wasm-tools component wit "$COMPOSED" | grep -qE "^  import host:graph-loader"; then
    MISSING="$MISSING host:graph-loader"
fi
if [ -n "$MISSING" ]; then
    echo "error: composed tiered artifact is missing required import(s):$MISSING" >&2
    echo "       tiered wire will not work without both — refusing to bless." >&2
    exit 1
fi

echo
echo "done. run with (Phase 5.1 bench harness):"
echo "  bash scripts/bench-wasi-nn-executorch-tiered.sh --legs=cpu --runs=5"
echo
echo "or manually:"
echo "  target/release/wasi-nn-native-host \\"
echo "    --component $COMPOSED \\"
echo "    --dir \"\$HOME/git/cognition-models/mobilenet-v2-executorch:/models\" \\"
echo "    --model \"\$HOME/git/cognition-models/mobilenet-v2-executorch/mobilenet_v2.pte\" \\"
echo "    --input /models/mobilenet_v2_sample.bin \\"
echo "    --delegate cpu"
