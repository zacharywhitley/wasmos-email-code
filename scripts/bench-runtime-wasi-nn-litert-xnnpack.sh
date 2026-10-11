#!/usr/bin/env bash
# Thin wrapper over bench-runtime-wasi-nn-litert-cpu.sh that flips the
# litert-runtime-native delegate from the CPU baseline (default TFL
# kernels) to XNNPACK. Same composed .wasm, same wasi:nn seam, same
# MobileNetV2 fixture, same argmax gold (795 / 0.3838) — only the
# in-guest delegate choice changes.
#
# ## Why this row exists (2026-08-25)
#
# `litert-runtime` uses CPU baseline (warm-median ~466ms). Native
# `litert` uses XNNPACK (warm-median ~62ms). The 7.5x delta was
# initially framed as "adopt-mode overhead through the wasi:nn seam"
# — an incorrect framing. Enabling XNNPACK for adopt-mode drops
# warm-median to ~74ms (6.3x speedup). Full doc:
# docs/litert-runtime-warm-perf.md.
#
# This row exists so the aggregator surfaces the CPU-vs-XNNPACK
# ablation on the same composed .wasm through the same seam. Keeping
# both rows preserves the "here's what the CPU-baseline TFL kernels
# cost through adopt-mode" measurement without losing the "here's
# what XNNPACK gets you" comparison.
#
# ## Enabler
#
# `web/src/runtime/speech.js` env allowlist was extended in commit
# `64c5bd3` to pass `LITERT_*` through to the guest. The delegate
# selection is read by `crates/wasi-nn-litert-component/src/lib.rs`
# at graph::load time. The XNNPACK backend itself has been in
# `crates/litert-runtime-native/` for a while (see line 263, the
# `Xnnpack(*mut ffi::TfLiteDelegate)` arm); this row just wires
# them together at bench time.
#
# ## Provider tag
#
# The underlying bench script (`bench-runtime-wasi-nn-litert-cpu.sh`)
# honors LITERT_RUNTIME_PROVIDER_TAG to distinguish the BENCH: line
# from the CPU-baseline row. The aggregator matches on this tag
# for the litert-runtime-xnnpack row's identity.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# Flip the delegate. Everything else — composed .wasm, fixture,
# runner-guest, driver, awk aggregation — is shared with the CPU
# baseline bench.
export LITERT_DELEGATE=xnnpack

# Provider tag surfaces as `provider=litert-runtime-xnnpack-node` in the
# BENCH: line so the cross-runtime aggregator's parse_field logic
# distinguishes this row from `litert-runtime-cpu-node`.
export LITERT_RUNTIME_PROVIDER_TAG=litert-runtime-xnnpack-node

exec bash "$ROOT/scripts/bench-runtime-wasi-nn-litert-cpu.sh" "$@"
