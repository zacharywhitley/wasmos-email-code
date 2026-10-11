# executorch-wasm patch stack — rebase needed for HEAD

**Status:** blocker identified, 2026-08-25. Peer-side rebase pending.

## The blocker

`~/git/executorch-wasm/scripts/build-wasi-sdk-webgpu.sh` applies a
patch stack from `~/git/executorch-wasm/patches/*.patch` onto an
ExecuTorch checkout. Patches 0001-0003 (broad Emscripten → wasi
guards) apply cleanly against HEAD; patch **0011-webgpu-cmake-wasi-
dawn-shim.patch does not**.

Reproduced 2026-08-25 by:

```
git clone --depth 100 https://github.com/pytorch/executorch \
  ~/scratch/executorch-conv-work/executorch
EXECUTORCH_DIR=~/scratch/executorch-conv-work/executorch \
BUILD_DIR=~/scratch/executorch-conv-work/executorch/build-wasi-sdk-webgpu \
WASI_DAWN_SHIM_DIR=~/git/executorch-wasm/crates/wasi-dawn-shim \
bash ~/git/executorch-wasm/scripts/build-wasi-sdk-webgpu.sh

# ==> applying WebGPU-relevant patches (0001-0003, 0011+)
#   applied: 0001-widen-emscripten-assert-fail-to-wasi.patch
#   applied: 0002-widen-cmake-wasm-gates-wasi.patch
#   applied: 0003-widen-threadpool-emscripten-guards.patch
# FAIL: cannot apply 0011-webgpu-cmake-wasi-dawn-shim.patch
```

## Why this matters

Cognition's `executorch-adopt-webgpu` aggregator row (14th) SKIPs
because it depends on `$HOME/git/executorch/build-wasi-sdk-webgpu/`
having current WebGPU backend products. Peer's `~/git/executorch/` is
2.5 weeks stale (commit `3dd7ccd1d8` from 2026-08-06); rebuilding it
in place would work but that checkout was on a detached HEAD with
uncommitted MLX WIP (per memory) so it's off-limits.

The natural path — build in a fresh clone — hits the patch-stack
drift issue above. Cannot proceed without a rebase.

## Concrete unblock

Peer needs to:

1. Rebase `~/git/executorch-wasm/patches/0011-webgpu-cmake-wasi-dawn-
   shim.patch` onto pytorch/executorch main (or whatever executorch
   commit is the new target). The upstream `backends/webgpu/CMakeLists
   .txt` has drifted enough that the fuzz factor doesn't cover it.
2. Verify 0011+ apply cleanly; possibly land other 00xx patches to
   accommodate ExecuTorch's landed conv family (which changed structure
   since patch 0011 was written).
3. Optionally: point `EXECUTORCH_DIR` env in the build script at a
   pinned SHA rather than "whatever HEAD is when you run it", so
   patch-stack rebase cadence is decoupled from the run cadence.

After that, cognition just re-runs:

```
TARGET_ARCH=wasm32-wasip2 bash scripts/executorch-mobilenet-webgpu-loader/build.sh
bash scripts/compose-executorch-mobilenet-webgpu-adopt.sh
node web/test/executorch-mobilenet-webgpu-adopt.headless.mjs
```

If the WebGPU delegate now recognizes `et_vk.conv_with_clamp.default`
(the fix on the upstream conv family — see memory
`executorch_webgpu_op_coverage.md` for the confirmation that
conv_with_clamp is registered at HEAD), the row should transition
SKIP → live.

## Cross-references

- `docs/upstream/executorch-webgpu-conv-with-clamp.md` — original
  scoping doc, before the "conv family already upstream" correction
  landed in commit `a5c7383`.
- `~/.claude/projects/-Users-zacharywhitley-git-cognition/memory/
  executorch_webgpu_op_coverage.md` — the memory record of the
  correction (peer's checkout was stale, HEAD has 124 WebGPU ops).
- `docs/wasi-p2-filesystem-stat-at-gap.md` — sibling blocker for the
  same aggregator row (stat() traps in adopt-mode).
