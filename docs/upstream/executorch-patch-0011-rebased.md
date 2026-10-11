# executorch-patch-0011-rebased — WASI CMake branch, rebased onto pytorch/executorch HEAD

**Status:** patch content verified as a clean structural rebase; not build-verified end-to-end (fresh clone lacks initialised third-party submodules, and initialising them is out of scope for this session — peer's own executorch tree already has them).

## What this file is

`executorch-patch-0011-rebased.patch` is a rebase of peer's `~/git/executorch-wasm/patches/0011-webgpu-cmake-wasi-dawn-shim.patch` onto pytorch/executorch HEAD (`7d163c9`, 2026-08-25). The prior patch was written before upstream ExecuTorch grew an `if(EMSCRIPTEN)` branch in `backends/webgpu/CMakeLists.txt`; the old patch's `if(APPLE) ... else()` context no longer exists so it fails `git apply --check`.

## What changed vs the prior patch

- The old patch replaced a single `find_package(Dawn REQUIRED)` block with an `if(WASI) ... else()` fork.
- Upstream HEAD now has `if(EMSCRIPTEN) ... else()` (native).
- Rebased patch changes the top-level branch to `if(WASI) ... elseif(EMSCRIPTEN) ... else()` (three-way).
- WASI arm content is identical to the prior patch (wasi-dawn-shim wiring).
- Install() block: same `if(WASI) ... else()` fork as prior.

Line count: 53 additions, 8 deletions in `backends/webgpu/CMakeLists.txt`.

## Verification status

- **Structural rebase**: verified. `git apply --check` succeeds on the fresh clone at HEAD.
- **Configure**: attempted, blocked at CMake `flatbuffers_ep` — the fresh clone's `third-party/flatbuffers` submodule isn't populated. Peer's `~/git/executorch/` has submodules initialised; running the build there (after peer rebases their patch stack + rebuilds) would exercise the rebased patch.
- **Ninja build**: NOT run (blocked on configure).

## How peer should integrate

1. Replace `~/git/executorch-wasm/patches/0011-webgpu-cmake-wasi-dawn-shim.patch` with this file (renamed to keep filename convention).
2. Rerun `bash scripts/build-wasi-sdk-webgpu.sh` — should now pass the apply step.
3. If configure + ninja succeed, cognition's `executorch-adopt-webgpu` runner + compose can be re-run against the fresh build products.

## Cross-references

- `docs/upstream/executorch-patch-stack-rebase.md` — the blocker doc that motivated this rebase.
- `~/git/executorch-wasm/patches/0011-webgpu-cmake-wasi-dawn-shim.patch` — the pre-rebase patch (peer-owned, do not modify from cognition side).
