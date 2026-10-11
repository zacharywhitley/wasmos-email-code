#!/usr/bin/env bash
# LiteRT WebGPU delegate bench — PLACEHOLDER STUB.
#
# ## Why this file exists
#
# Cross-runtime aggregators (`scripts/bench-mobilenetv2-all-runtimes.sh`)
# want to invoke every runtime's WebGPU leg. Every other runtime lands
# one; LiteRT can't yet. This stub gives the aggregator a script to
# call and emits a well-formed `SKIP` line explaining exactly why —
# instead of the aggregator inventing a shell error or falsely
# reporting "leg missing".
#
# ## Blocker summary (as of 2026-08-23)
#
# LiteRT's WebGPU delegate depends on Google-internal `@ml_drift`
# — closed source, Bazel-only, no CMake, no darwin `.dylib`
# prebuilts. Three orthogonal blockers, all upstream:
#
#   1. `~/git/LiteRT/WORKSPACE:389-396` declares `ml_drift` as an
#      `http_archive` with no `urls` field — populated only via
#      Google-internal copybara. Even if the source appeared, every
#      WebGPU-relevant delegate TU pulls ~20 headers from
#      `@ml_drift//ml_drift/{common,webgpu}/*`
#      (docs/litert-wasm-phases/PHASE_5_4A_FINDINGS.md:222-235).
#
#   2. `ml_drift_delegate/` is Bazel-only — no `CMakeLists.txt`
#      anywhere, so a wasi-sdk build would need net-new CMake
#      authoring on top of a Bazel-tarball extract.
#
#   3. Google ships WebGPU delegate `.so`/`.dll` prebuilts for
#      Linux and Windows only — no Mac `.dylib`.
#
# The executorch-wasm shim template (wasi-dawn-shim, patch 0011) is
# NOT applicable: executorch-wasm's WebGPU backend is Dawn-shaped
# (open source in `pytorch/executorch/backends/webgpu/`), so their
# 1504 lines of `webgpu_impl.c` map `wgpu*()` onto
# `browser:webgpu@0.8.0`. LiteRT's WebGPU delegate is ml_drift-
# shaped and ml_drift is closed source — there is nothing to shim
# under. See PHASE_5_4C_FINDINGS.md:479-497 for the full framing.
#
# ## Cognition-side readiness
#
# Everything on our side of the boundary is ready. When the upstream
# blockers unblock, this file becomes the real bench in
# ~1-2 days of last-mile wiring:
#
#   - `crates/litert-runtime-component/wit/world.wit:43-46` already
#     declares the `litert-runtime-component-webgpu` world.
#   - `crates/litert-runtime-component/Cargo.toml` already declares
#     the `browser:webgpu` tree-dep.
#   - Cognition's WebGPU JS router (used by tvm-webgpu-full, executorch-
#     webgpu) is drop-in compatible.
#
# ## Track upstream
#
#   - Publish `libLiteRtWebGpuAccelerator.dylib` prebuilts for
#     `darwin_arm64` / `darwin_x86_64` under
#     `~/git/LiteRT/litert/prebuilt/`.
#   - Open-source `@ml_drift` (or ship an official binary distribution
#     the LiteRT-wasm componentization path can bind against).
#   - Add `CMakeLists.txt` to `ml_drift_delegate/` so the delegate
#     is buildable off Bazel.
#
# See `docs/litert-wasm-phases/PHASE_5_4A_FINDINGS.md`,
# `PHASE_5_4B_FINDINGS.md`, `PHASE_5_4C_FINDINGS.md` for the full
# investigation and the fold-side scaffolding that's already in place.

set -euo pipefail

# Escape hatch: `LITERT_WEBGPU_FORCE_TRY=1` lets a future maintainer
# short-circuit the stub without editing the file — useful once the
# upstream blockers move. Today it does nothing except log the intent.
if [ "${LITERT_WEBGPU_FORCE_TRY:-0}" = "1" ]; then
    echo "bench-wasi-nn-litert-webgpu: LITERT_WEBGPU_FORCE_TRY=1 set, but the real bench isn't wired yet." >&2
    echo "See the header of this script for the upstream blockers that still need to close." >&2
fi

# Emit the SKIP line in the shape scripts/bench-mobilenetv2-all-runtimes.sh
# expects (`^SKIP `), plus a machine-readable env-var-shaped tag so
# aggregators/CI can detect the upstream-blocker case without parsing
# free text.
cat <<'EOF' >&2
SKIP litert-webgpu: LITERT_WEBGPU_BLOCKED_ON_UPSTREAM=ml-drift-source
  - @ml_drift closed source (LiteRT WORKSPACE:389-396, no urls field)
  - ml_drift_delegate/ is Bazel-only (no CMakeLists)
  - no Mac .dylib prebuilts for libLiteRtWebGpuAccelerator
  See docs/litert-wasm-phases/PHASE_5_4C_FINDINGS.md and
      docs/litert-wasm-phases/PHASE_5_4A_FINDINGS.md.
EOF
exit 0
