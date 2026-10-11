# Phase 3b Findings — XNNPACK-under-wasi-sdk for LiteRT

Phase 3b lands `TFLITE_ENABLE_XNNPACK=ON` on top of the Phase 3 base
build. Same target triple (`wasm32-wasip2`), same toolchain wrapper,
same warm-cache reuse discipline; the only new work is the
XNNPACK/pthreadpool/cpuinfo compile-under-wasi patch surface.

Rationale for Phase 3 → 3b split: base build ships a
reference-kernels-only interpreter that unblocks Phase 4 (component
wrap + host wiring). XNNPACK adds the fast-path CPU kernels — a
performance win, not a correctness gate. Splitting them lets the
integration lane land against the base build while the perf lane
matures independently.

## Status

- **XNNPACK-on build: PASSES.** All five deliverables produced,
  every archive `file format wasm`, 2,888 `xnn_*` symbols in
  `libXNNPACK.a`. See §"Artifact sizes" and §"Success-criteria
  check" for full numbers.
- Target triple: **`wasm32-wasip2` (single-threaded)** — pthreadpool
  runs on the `src/shim.c` single-threaded implementation via patch
  0006. The `wasm32-wasip2-threads` variant (real pthreads +
  `src/pthreads.c`) is deferred to Phase 3c along with the toolchain
  wrapper `cmake/wasi-sdk-toolchain-threads.cmake` (peer analog:
  `~/git/executorch-wasm/cmake/wasi-sdk-toolchain-threads.cmake`).
- New patches: **7** (0003–0009). Full descriptions in
  `patches/README.md`.
  - **5 cross-ported from ExecuTorch peer** (0004→0003, 0005→0004,
    0006→0005, 0007→0006, 0009→0007) with minor line-number and
    surrounding-context adjustments for LiteRT's newer XNNPACK pin.
  - **2 unique to LiteRT** (0008, 0009). Both patch LiteRT's own
    `tflite/delegates/xnnpack/` sources — no peer analog because
    ExecuTorch does its XNNPACK integration in
    `backends/xnnpack/`, not through TFLite delegate code.
- **1 extension beyond the peer patch set**: patch 0005 grew a third
  hunk on `src/xnnpack/common.h` to force `XNN_HAS_MMAP=0` on
  `__wasi__`. LiteRT's newer XNNPACK pin (`8388bd7869`) added an
  mmap-based weight-cache allocator in `src/memory.c`; the older pin
  the peer targets didn't have it.

## Patches landed (delta from Phase 3)

| Patch | Target | Hunks | Peer analog |
|-------|--------|-------|-------------|
| `0003-xnnpack-widen-cmake-wasm-wasi.patch` | `xnnpack/CMakeLists.txt` | 4 | peer 0004 (extends: keep `-mfp16` on WASI) |
| `0004-xnnpack-vcvt-wasm-simd128-include.patch` | `xnnpack/src/f32-q[us]8-vcvt/{gen/*,*}.c[.in]` | 18 files (16 gen + 2 templates) | peer 0005 (unchanged) |
| `0005-xnnpack-emscripten-header-guards-wasi.patch` | `xnnpack/src/{memory.c,runtime.c,xnnpack/common.h}` | 3 (peer had 2) | peer 0006 (adds `common.h` hunk for the newer weight-cache allocator) |
| `0006-pthreadpool-widen-cmake-wasi.patch` | `pthreadpool-source/CMakeLists.txt` | 2 | peer 0007 (line numbers adjusted for a slightly newer pthreadpool pin `02460584c609`) |
| `0007-cpuinfo-widen-wasm-init-emscripten.patch` | `cpuinfo/src/init.c` | 1 | peer 0009 (unchanged) |
| `0008-tflite-xnnpack-file-util-wasi-dup.patch` | `tflite/delegates/xnnpack/file_util.cc` | 1 (LiteRT-side) | none — LiteRT-side delegate code, no peer analog |
| `0009-tflite-xnnpack-mmap-handle-gate-include.patch` | `tflite/delegates/xnnpack/mmap_handle.cc` | 1 (LiteRT-side) | none — LiteRT-side delegate code, no peer analog |

Patches 0008 and 0009 target LiteRT's own XNNPACK delegate code
(`tflite/delegates/xnnpack/`). No peer analog exists because
ExecuTorch's XNNPACK integration lives in `backends/xnnpack/`, not
through the TFLite C++ delegate layer.

Peer patches **NOT** cross-ported:

| Peer patch | Reason skipped |
|------------|----------------|
| `0001-widen-emscripten-assert-fail-to-wasi.patch` | ExecuTorch-only: guards a PyTorch c10 vendored header. LiteRT doesn't vendor c10. |
| `0002-widen-cmake-wasm-gates-wasi.patch` | ExecuTorch-only: widens `EMSCRIPTEN` gate around `executor_runner` and the `extension/wasm` subtree. No LiteRT equivalent. |
| `0003-widen-threadpool-emscripten-guards.patch` | ExecuTorch-only: guards `pthread_atfork` in `extension/threadpool/threadpool.cpp`. LiteRT does not use ExecuTorch's threadpool. |
| `0008-xnnpack-weights-cache-guard-exceptions.patch` | ExecuTorch-only: guards `try/catch` in `backends/xnnpack/runtime/XNNWeightsCache.cpp` under `-fno-exceptions`. LiteRT's XNNPACK delegate doesn't use try/catch — no analog needed. |
| `0010-threadpool-wasi-skip-cpuinfo-init.patch` | ExecuTorch-only: threadpool.cpp cpuinfo guard. LiteRT does not use ExecuTorch's threadpool. |
| `0011-webgpu-cmake-wasi-dawn-shim.patch` | ExecuTorch-only: WebGPU backend cmake widen. LiteRT's GPU delegate is Vulkan/OpenGL/OpenCL, not wired through Dawn under wasi — separate lane if needed later. |
| `0020-*` / `0021-*` | Thread-flavor patches for the p1-threads variant — deferred to Phase 3c. |

## Toolchain changes

The wasi-sdk toolchain wrapper (`cmake/wasi-sdk-toolchain.cmake`)
grows one new option:

| Option | Effect |
|--------|--------|
| `LITERT_XNNPACK_NO_FILE_MAPPING=ON` | Adds `-DXNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG` to `CMAKE_{C,CXX}_FLAGS_INIT`. LiteRT ships this escape-hatch define natively (routes `mmap_handle.cc`'s Map/UnMap/Lock/Unlock paths through `new[]`/`delete[]`/`Read`); combined with patch 0009 (which gates the top-of-file `<sys/mman.h>` include on the same macro) it lets the weight-cache TU compile clean under wasi-sdk. `build-wasi-sdk.sh --with-xnnpack` sets it. |

No new global compile/link flags. Base-build discipline (no
`_WASI_EMULATED_MMAN`, no `-lwasi-emulated-mman`) is preserved.

## Build-script changes

`scripts/build-wasi-sdk.sh` gains:

1. **`X-Apply-In:` metadata routing** for patches. Patches with
   `# X-Apply-In: <dep>` on line 1 apply at
   `$NATIVE_BUILD/<dep>/` (default
   `~/git/LiteRT/cmake_build_c_api/<dep>/`); patches without the
   metadata apply at `$LITERT_SRC` (unchanged from Phase 3). Apply +
   revert uniformly via `git apply` / `git apply --reverse`, works on
   git repos (xnnpack, cpuinfo, FXdiv-source) and non-git dirs
   (pthreadpool-source, FP16-source) alike because `git apply` is a
   plain diff applier.
2. **FetchContent source-dir pins**:
   `-DFETCHCONTENT_SOURCE_DIR_XNNPACK=$NATIVE_BUILD/xnnpack` and
   `-DFETCHCONTENT_SOURCE_DIR_CPUINFO=$NATIVE_BUILD/cpuinfo` — bypass
   the FetchContent git-clone-into-`$BUILD_DIR/<dep>` step that was
   overwriting our symlinks and invisible to our patches. Without
   these pins, FetchContent detected each dep as un-populated
   (populate flag is scoped to the current build tree, not the native
   one) and re-cloned a fresh copy — leaving the patched source
   unused. This was the root cause of Phase 3's original
   "Unrecognized CMAKE_SYSTEM_NAME value 'WASI'" error persisting
   after patch 0003 was applied (see build-3b-{01,02}.log).
3. **`FP16_SOURCE_DIR` / `PTHREADPOOL_SOURCE_DIR` pins** at configure
   time when `--with-xnnpack` fires. tflite/CMakeLists.txt short-
   circuits its `configure_file … execute_process(cmake --build …)`
   download dance when those vars are already defined — sidesteps
   the "FP16 download extract failure" Phase 3 hit and makes the
   build fully offline reproducible.
4. **`XNNPACK_BUILD_TESTS=OFF` / `XNNPACK_BUILD_BENCHMARKS=OFF`** —
   prevents XNNPACK's own cmake from pulling in googletest /
   googlebenchmark under wasi-sdk (both would fatal on network fetch;
   neither is a runtime deliverable).
5. **`LITERT_XNNPACK_NO_FILE_MAPPING=ON`** — toolchain-wrapper option
   documented above.

## Build sequence traced

Iterations captured in `../scratchpad/build-3b-{01..NN}.log`:

1. **FetchContent overwrites patched xnnpack.** Configure hit
   `Unrecognized CMAKE_SYSTEM_NAME value "WASI"` at
   `xnnpack/CMakeLists.txt:411` even after patch 0003 was applied.
   Root cause: FetchContent re-cloned XNNPACK into `$BUILD_DIR/xnnpack`
   (overwriting the symlink), so cmake read an un-patched copy. Fixed
   by adding `-DFETCHCONTENT_SOURCE_DIR_XNNPACK=$NATIVE_BUILD/xnnpack`
   which tells FetchContent to use the pre-populated dir directly.
2. **wasm f16 relaxed-simd kernels miss `+fp16`.** XNNPACK compilation
   failed with `always_inline function 'wasm_f16x8_pmin' requires
   target feature 'fp16'` (and 5 sibling errors on
   `wasm_f16x8_pmax` / `_mul` / `_relaxed_madd` / `_div` / `_add`).
   Root cause: peer patch 0004 skipped `-mfp16` on WASI, but LiteRT's
   XNNPACK pin (`8388bd7869`) added wasm-f16 relaxed-simd kernels in
   `src/xnnpack/simd/f16-wasmrelaxedsimd.h` that need the +fp16 target
   feature. Fixed by promoting `-mfp16` to fire on WASI too (verified
   wasi-sdk-p2 clang accepts it via a probe compile).
3. **`memory.c` uses mmap/PROT_READ/MAP_ANONYMOUS.** XNNPACK's
   `allocate_buffer` in `src/memory.c` reaches for `mmap(MAP_ANONYMOUS)`
   when `XNN_HAS_MMAP=1`. Root cause: `XNN_HAS_MMAP` defaults to 1 on
   any non-Windows target, including wasi. Fixed by extending patch
   0005 with a `common.h` hunk that forces `XNN_HAS_MMAP=0` on
   `__wasi__` (mirrors the WINDOWS arm) — routes through the
   `malloc`-emulation fallback that's already there for `XNN_HAS_MMAP=0`.
4. **`file_util.cc` uses `dup()`.** LiteRT's XNNPACK delegate calls
   `dup(fd)` in `FileDescriptor::Duplicate(int fd)`. wasi-libc has no
   `dup()`. Fixed by patch 0008: return `FileDescriptor(-1)` on
   `__wasi__`. The fd-duplication surface is exercised only by the
   XNNPACK weight-cache (off by default); callers check `IsValid()`
   and skip the cache path gracefully on invalid fds.
5. **`mmap_handle.cc` uses `mmap(MAP_SHARED, file_fd)`.** LiteRT's
   XNNPACK delegate maps weight-cache files via `mmap(MAP_SHARED)` in
   `mmap_handle.cc`. wasi-libc's `<sys/mman.h>` `#error`s without
   `_WASI_EMULATED_MMAN`, and the emulation shim can't back
   `MAP_SHARED`. Fixed by patch 0009 + the new toolchain option
   `LITERT_XNNPACK_NO_FILE_MAPPING=ON`: LiteRT ships
   `XNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG` as an escape hatch that
   routes those paths through `new[]`/`delete[]`/`Read`; the patch
   additionally gates the top-of-file `<sys/mman.h>` include on the
   same macro.

## Artifact sizes

Measured 2026-08-22 after the final clean rebuild
(`bash scripts/build-wasi-sdk.sh --with-xnnpack`).

| Artifact | Path | Base (Phase 3) | XNNPACK-on (Phase 3b) |
|----------|------|----------------|------------------------|
| `libtensorflowlite_c.a` | `$BUILD_DIR/` | 222,508 B | 222,508 B (unchanged — thin C-ABI wrapper, XNNPACK linked in downstream) |
| `libtensorflow-lite.a` | `$BUILD_DIR/tensorflow-lite/` | 6,143,754 B | 6,144,296 B (+542 B; delegate registration hooks) |
| `libXNNPACK.a` | `$LITERT_DEPS_DIR/xnnpack-build/` | — | 1,170,680 B (new) |
| `libpthreadpool.a` | `$BUILD_DIR/pthreadpool/` | — | 63,942 B (new, single-threaded shim `src/shim.c`) |
| `libxnnpack-delegate.a` | `$BUILD_DIR/tensorflow-lite/` | — | 393,138 B (new; LiteRT's `tflite/delegates/xnnpack/*.cc`) |

XNNPACK symbol count (via `~/wasi-sdk/bin/llvm-nm libXNNPACK.a | grep -ic '\bxnn_'`): **2,888**.

Note on the `libXNNPACK.a` path: XNNPACK is pulled in via `FetchContent`,
so its binary tree lands at `${FETCHCONTENT_BASE_DIR}/xnnpack-build/`
rather than `${BUILD_DIR}/xnnpack/` (which is a symlink into the shared
`$LITERT_DEPS_DIR`). See §"Known caveat: `_deps` contamination" below.

## Success-criteria check

| Criterion | Result |
|-----------|--------|
| `libtensorflowlite_c.a` produced | ✅ |
| `libtensorflow-lite.a` produced | ✅ |
| `libXNNPACK.a` produced (via FetchContent, in `$LITERT_DEPS_DIR/xnnpack-build/`) | ✅ |
| `libpthreadpool.a` produced (single-threaded shim) | ✅ |
| `libxnnpack-delegate.a` produced | ✅ |
| All five archives wasm-format (`llvm-objdump -h | grep 'file format wasm'`) | ✅ |
| XNNPACK symbols present (`nm libXNNPACK.a | grep -c xnn_` > 100) | ✅ 2,888 |
| `~/git/LiteRT/` clean after every build (trap discipline) | ✅ |
| Warm caches respected (no source re-downloads on this run) | ✅ |
| Full apply → build → revert round-trip idempotent (repeatable) | ✅ |

## Known caveat: `_deps` contamination (fixed in Phase 3c)

The wasi build shares `$LITERT_DEPS_DIR` (default
`$LITERT_SRC/cmake_build_c_api/_deps`) with the native build for
FetchContent source and download reuse. This works cleanly for the
`_deps/*-src/` and `_deps/*-subbuild/` subtrees (source + download
metadata), but the `_deps/*-build/` subtrees are per-toolchain binary
trees. After a `--with-xnnpack` wasi build, every
`$LITERT_DEPS_DIR/*-build/` directory contains **wasm object files
and archives**, not native ones — subsequent runs of
`scripts/build-tflite-c.sh` (native) will fail incremental builds
against the contaminated `_deps/xxx-build/` trees.

Recovery (until Phase 3c ships): wipe the contaminated subtrees
before the next native build:

```bash
rm -rf $LITERT_DEPS_DIR/*-build $LITERT_DEPS_DIR/*-subbuild
# or: bash scripts/build-tflite-c.sh --clean
```

**Fixed in Phase 3c.** `LITERT_DEPS_DIR` now defaults to
`$BUILD_DIR/_deps` (per-build binary tree). Sources shared via
`FETCHCONTENT_SOURCE_DIR_<UPPER>` pins to `$NATIVE_BUILD/<dep>/` for
all 11 FetchContent-declared deps LiteRT pulls in the base +
XNNPACK-on configuration. See `docs/PHASE_3C_FINDINGS.md`.

## Deferred to Phase 3c

- **`wasm32-wasip2-threads` (real pthreads).** Cross-port peer patches
  `0020-pthreadpool-wasi-threads-real-impl.patch` and
  `0021-threadpool-wasi-threads-env-num-threads.patch`. Needs
  companion toolchain wrapper (peer analog:
  `~/git/executorch-wasm/cmake/wasi-sdk-toolchain-threads.cmake`).
- **WebGPU delegate under wasi-sdk.** LiteRT's GPU delegate is
  Vulkan/OpenGL/OpenCL, not wired through Dawn. If Phase 4+ needs
  browser-webgpu-backed acceleration, adapt peer 0011 for LiteRT's
  delegate integration. Not needed for the CPU-only reference /
  XNNPACK lanes.

## Repos + pins (delta from Phase 3)

| Repo | Pin | Notes |
|------|-----|-------|
| LiteRT | HEAD `f6745779` (unchanged) | Patches 0001-0002 (Phase 2.5b + 3) + 0008-0009 (Phase 3b) apply cleanly on this HEAD. |
| XNNPACK | `8388bd7869` (LiteRT's `xnnpack.cmake` GIT_TAG) | Patches 0003-0005 apply cleanly. `_deps` cache reused from native build via `-DFETCHCONTENT_SOURCE_DIR_XNNPACK=…`. |
| pthreadpool | `02460584c609` (LiteRT's `DownloadPThreadPool.cmake` URL hash) | Patch 0006 applies cleanly. Source dir reused via `-DPTHREADPOOL_SOURCE_DIR=…`. |
| cpuinfo | `8ce83db8580` (LiteRT's `cpuinfo.cmake` GIT_TAG) | Patch 0007 applies cleanly. Cache reused via `-DFETCHCONTENT_SOURCE_DIR_CPUINFO=…`. |
| FP16 | `0a92994d729` (LiteRT's `DownloadFP16.cmake` URL hash) | No patch. Source dir reused via `-DFP16_SOURCE_DIR=…`. |
| FXdiv | (LiteRT `FetchContent`, GIT_TAG unrecorded) | No patch. Falls back to fresh git-clone into `$BUILD_DIR/FXdiv-source` on first configure (cached thereafter). |
| wasi-sdk | 33.0+m at `~/wasi-sdk` | Unchanged from Phase 3. |
