# patches/litert/

Upstream-source patches applied at build time only against the LiteRT
source tree (`$LITERT_SRC`, typically `~/git/LiteRT/`) and its
FetchContent-vendored deps under `$NATIVE_BUILD/`. Do not check the
patched state of the LiteRT source tree into any repo — the build
scripts apply → build → revert via `git apply` + `git checkout --`, so
the upstream tree stays clean between builds.

Provider-namespaced under `patches/litert/` (introduced on the
litert-wasm → cognition fold, 2026-08-23) so that peer providers
(ExecuTorch, ORT, TVM) can carry their own `patches/<provider>/`
directories side-by-side without collision. Applied by
`scripts/build-litert-wasi-sdk.sh` and `scripts/build-litert-tflite-c.sh`
under cognition; matches the `~/git/executorch-wasm/patches/`
discipline (same `X-Apply-In` metadata, same `git --git-dir=/dev/null
apply` invocation).

## Series

| Patch | Target | Purpose | Applied by |
|-------|--------|---------|------------|
| `0001-tflite-c-cmakelists-litert-layout.patch` | `$LITERT_SRC` | Fix `TF_SOURCE_DIR` / `TFLITE_SOURCE_DIR` derivations in `tflite/c/CMakeLists.txt` for the LiteRT repo layout (was authored for the TF monorepo layout where TFLite lived under `tensorflow/lite/`). | `scripts/build-litert-tflite-c.sh`, `scripts/build-litert-wasi-sdk.sh` |
| `0002-tflite-cmakelists-wasi-mmap-disabled.patch` | `$LITERT_SRC` | Add `-DTFLITE_MMAP_DISABLED` when `CMAKE_SYSTEM_NAME=WASI`, mirroring the existing Windows branch. Routes `tflite/kernels/internal/optimized/fully_connected_4bit.h`'s anonymous-mmap prepack cache through its `new uint8_t[]` fallback — wasi-libc's `sys/mman.h` `#error`s without `_WASI_EMULATED_MMAN` and the shim doesn't support anonymous mmap regardless. | `scripts/build-litert-wasi-sdk.sh` |
| `0003-xnnpack-widen-cmake-wasm-wasi.patch` | `$NATIVE_BUILD/xnnpack` | (Phase 3b, updated Phase 5.1) Five hunks. Four widen EMSCRIPTEN-only branches to fire for `CMAKE_SYSTEM_NAME=WASI` too: (a) target-processor detection (`wasm`), (b) `XNN_ENABLE_CPUINFO=0` (mirrors Hexagon arm), (c) system-name allowlist regex (`\|WASI`), (d) wasm-SIMD compile options (**`-msimd128 -mrelaxed-simd` only — NO `-mfp16`**, Phase 5.1). The Emscripten arm keeps `-mfp16` unchanged. Fifth hunk (Phase 5.1): (e) post-append filter on `PROD_MICROKERNEL_SRCS` / `NON_PROD_MICROKERNEL_SRCS` under `CMAKE_SYSTEM_NAME=WASI` — excludes fp16-native `f16-v{approxgelu,cos,exp,log,sin,sqrt,tanh}-wasmrelaxedsimd*.c` (files that inline `wasm_f16x8_*` intrinsics requiring `-mfp16` to compile) while keeping their `f16-f32acc-v...-wasmrelaxedsimd*.c` siblings and the `f32-f16-vcvt-wasmrelaxedsimd*.c` conversion kernels. Rationale: `-mfp16` emits SIMD-prefix opcode `0xfd 0x13f` (WebAssembly half-precision proposal, phase 2/3), rejected by wasm-tools 1.254 / wasmtime 47 at component validation. Companion CMake option `XNNPACK_ENABLE_WASMRELAXEDSIMDFP16=OFF` (set by `build-litert-wasi-sdk.sh --with-xnnpack`) makes `configs/unary-elementwise-config.c` fall through to the fp32acc kernel path. | `scripts/build-litert-wasi-sdk.sh --with-xnnpack` |
| `0004-xnnpack-vcvt-wasm-simd128-include.patch` | `$NATIVE_BUILD/xnnpack` | (Phase 3b) Swap `#include <arm_neon.h>` → `#include <wasm_simd128.h>` in 16 generated wasmsimd vcvt kernels + 2 templates. The kernels use pure wasm intrinsics; the arm_neon.h include is dead on wasm targets but happens to work under Emscripten (which ships arm_neon.h → wasm_simd128.h). wasi-sdk has no arm_neon.h. Ports peer patch 0005. | `scripts/build-litert-wasi-sdk.sh --with-xnnpack` |
| `0005-xnnpack-emscripten-header-guards-wasi.patch` | `$NATIVE_BUILD/xnnpack` | (Phase 3b) Three file-local hunks: `src/memory.c` narrows `#if XNN_PLATFORM_WEB` → `#if defined(__EMSCRIPTEN__)` around the emscripten-only `<emscripten/emscripten.h>` include; `src/runtime.c` sets `_POSIX_C_SOURCE=200809L` on `__wasi__` before `<time.h>` so `clock_gettime` + `CLOCK_MONOTONIC` are declared; `src/xnnpack/common.h` forces `XNN_HAS_MMAP=0` on `__wasi__` to route `memory.c`'s allocate/release/resize paths through the malloc-emulation fallback (mirrors the WINDOWS arm). Ports peer patch 0006 + extends with the `common.h` hunk (peer's older XNNPACK pin didn't have the weight-cache mmap allocator that needs it). | `scripts/build-litert-wasi-sdk.sh --with-xnnpack` |
| `0006-pthreadpool-widen-cmake-wasi.patch` | `$NATIVE_BUILD/pthreadpool-source` | (Phase 3b) Widen `IF(EMSCRIPTEN)` around source-list selection and `IF(NOT CMAKE_SYSTEM_NAME STREQUAL "Emscripten")` around `FIND_PACKAGE(Threads REQUIRED)` to also cover WASI. wasi-sdk-p2 has no pthreads → single-threaded shim `src/shim.c`. Ports peer patch 0007. | `scripts/build-litert-wasi-sdk.sh --with-xnnpack` |
| `0007-cpuinfo-widen-wasm-init-emscripten.patch` | `$NATIVE_BUILD/cpuinfo` | (Phase 3b) Narrow the wasm arm of `cpuinfo_initialize()` to only call `cpuinfo_emscripten_init()` under `__EMSCRIPTEN__`; on other wasm targets (`__wasi__` for us) fall through to `cpuinfo_log_error("...not supported...")` and let callers handle a false return. XNNPACK's hardware-config.c falls back to `xnn_uarch_unknown` — correct on wasm32 where microkernel selection is compile-time. Ports peer patch 0009. | `scripts/build-litert-wasi-sdk.sh --with-xnnpack` |
| `0008-tflite-xnnpack-file-util-wasi-dup.patch` | `$LITERT_SRC` | (Phase 3b) Guard `FileDescriptor::Duplicate(int fd)` in `tflite/delegates/xnnpack/file_util.cc` on `__wasi__` — wasi-libc has no `dup()`. Return `FileDescriptor(-1)` on wasi; the fd-duplication surface is only used by the XNNPACK weight-cache (off by default) and callers already handle invalid fds gracefully. | `scripts/build-litert-wasi-sdk.sh --with-xnnpack` |
| `0009-tflite-xnnpack-mmap-handle-gate-include.patch` | `$LITERT_SRC` | (Phase 3b) Gate `tflite/delegates/xnnpack/mmap_handle.cc`'s top-of-file `<sys/mman.h>` include on `!defined(XNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG)`. LiteRT already ships the escape-hatch macro that routes Map/UnMap/Lock/Unlock through `new[]`/`delete[]`/`Read` fallbacks; the header include was left unconditional though. The wasi build sets `LITERT_XNNPACK_NO_FILE_MAPPING=ON` in the toolchain (adds `-DXNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG`), which combined with this patch makes the file compile clean under wasi-sdk. | `scripts/build-litert-wasi-sdk.sh --with-xnnpack` |
| `0010-pthreadpool-wasi-threads-real-impl.patch` | `$NATIVE_BUILD/pthreadpool-source` | (Phase 3c) Supplements patch 0006. Under `cmake/wasi-sdk-toolchain-threads.cmake` (which targets `wasm32-wasip1-threads` and sets `PTHREADPOOL_WASI_THREADS=ON`), pthreadpool selects `src/portable-api.c` + `src/memory.c` + `src/pthreads.c` (real threaded impl) instead of `src/shim.c`. Also skips `FIND_PACKAGE(Threads)` under WASI (wasi-sdk clang's `-pthread` handles the sysroot + `-lpthread`) and adds WASI to the `TARGET_COMPILE_OPTIONS(pthreadpool PUBLIC -pthread)` allowlist so downstream consumers inherit the flag. Backward-compatible: without `PTHREADPOOL_WASI_THREADS`, the single-thread shim path from patch 0006 still fires. Ports peer patch 0020. | `scripts/build-litert-wasi-sdk.sh --threads` |

## Upstream status

None of these patches are proposed upstream. LiteRT's authored build
path is Bazel; the CMake surface is unmaintained and structurally
stale for the current repo layout. Google's own recommendation for
LiteRT builds is `bazel build //litert/cc:litert_compiled_model`.

We stay on CMake for cognition parity with the ExecuTorch and ORT
integrations (all three land as CMake targets, none as Bazel targets).

Patches 0003-0007 target upstream vendored deps (XNNPACK, pthreadpool,
cpuinfo) that LiteRT pulls via `FetchContent`. Each is an OR-widen of
an existing Emscripten-only arm (`|| CMAKE_SYSTEM_NAME STREQUAL "WASI"`
or `|| defined(__wasi__)`), so an Emscripten or native build sees them
as identity — upstream-viable.

## Apply order & targets

Numeric prefix determines order. Patches may declare a target
subdirectory via a `# X-Apply-In: <dep>` metadata comment on the first
line; the `<dep>` is resolved to `$NATIVE_BUILD/<dep>/` (default
`$LITERT_SRC/cmake_build_c_api/<dep>/`). Patches without the metadata
apply at `$LITERT_SRC` (the LiteRT source tree).

`scripts/build-litert-wasi-sdk.sh` applies the full series;
`scripts/build-litert-tflite-c.sh` only needs patch `0001` (native
build, XNNPACK stays on the system dep resolver).

The wasi-sdk script uses
`cd <target> && git --git-dir=/dev/null apply` for apply and
`--reverse` for revert. The `--git-dir=/dev/null` prefix detaches
the invocation from any enclosing git repo — without it, `git
apply` silently skips ("Skipped patch 'X'") whenever the target dir
is UNTRACKED inside a surrounding repo (which is the case for
`pthreadpool-source`, `FP16-source`, `kleidiai-source`,
`FXdiv-source` — all populated post-hoc by cmake's ExternalProject
inside the LiteRT tree but never committed). With the prefix it
works uniformly on git repos (xnnpack, cpuinfo — with their own
`.git`) and on non-git dirs alike.

All patches apply cleanly against:

- LiteRT HEAD `f67457790c9c2ab67347d6fe53270e8d3df20868`
- XNNPACK pin `8388bd7869` (LiteRT's `tools/cmake/modules/xnnpack.cmake` GIT_TAG)
- pthreadpool pin `02460584c609` (LiteRT's `tflite/cmake/DownloadPThreadPool.cmake`)
- cpuinfo pin `8ce83db8580` (LiteRT's `tools/cmake/modules/cpuinfo.cmake` GIT_TAG)

Verified 2026-08-22; patch 0003 extended 2026-08-23 (Phase 5.1 `-mfp16` strip + fp16 microkernel filter).
