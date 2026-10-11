# Phase 3c Findings — `_deps/` isolation + wasm32-wasip1-threads variant

Phase 3c has two parts:

- **Part A** — end the `_deps/*-build/` cross-contamination Phase 3b
  documented as a known caveat. Give the native and wasi builds their
  own `_deps/` binary trees; share source dirs (including applied
  patches) via `FETCHCONTENT_SOURCE_DIR_<UPPER>` pins.
- **Part B** — add a wasi threads variant with real pthreads via
  wasi-libc-pthread. New toolchain wrapper
  (`cmake/wasi-sdk-toolchain-threads.cmake`), one cross-ported patch
  from the ExecuTorch peer (`0010`), and a `--threads` flag on
  `scripts/build-wasi-sdk.sh`. Task doc called this
  `wasm32-wasip2-threads`; the shipping wasi-sdk here ships only
  `wasm32-wasip1-threads` (no `wasm32-wasip2-threads` sysroot) so the
  toolchain targets `wasm32-wasip1-threads` — same rationale as the
  ExecuTorch peer.

## Status

- **Part A** — SHIPPED. Native and wasi builds interleave freely
  without `rm -rf _deps/*-build`; the wasi build's `libXNNPACK.a`
  lands at `$BUILD_DIR/_deps/xnnpack-build/` under the wasi tree;
  native `_deps/xnnpack-build/libXNNPACK.a` stays `mach-o arm64`
  regardless of ordering.
- **Part B** — SHIPPED. New toolchain
  `cmake/wasi-sdk-toolchain-threads.cmake` targets
  `wasm32-wasip1-threads`. Patch `0010` extends patch `0006` to
  route pthreadpool through `src/portable-api.c` +
  `src/memory.c` + `src/pthreads.c` when
  `PTHREADPOOL_WASI_THREADS=ON`.
  `scripts/build-wasi-sdk.sh --threads` builds into
  `$LITERT_SRC/cmake_build_wasi_sdk_threads/`.
- **Bonus fix** — patch-application bug in Phase 3b was silently
  skipping every patch that targeted a non-git dir inside the
  LiteRT tree (`pthreadpool-source`, `FP16-source`, ...). See
  §"Bonus: patch-application fix" below.

## Part A — `_deps/` isolation

### The bug

Phase 3b's `build-wasi-sdk.sh` set
`FETCHCONTENT_BASE_DIR=$LITERT_SRC/cmake_build_c_api/_deps` — the
same path the native build uses. This shared:

- `_deps/*-src/` — source dirs (fine to share; patches apply +
  revert atomically)
- `_deps/*-subbuild/` — FetchContent bookkeeping (fine)
- `_deps/*-build/` — **binary output trees** (NOT fine — one
  toolchain overwrites the other's `.o` and `.a` files)

Result: after any `--with-xnnpack` wasi run, every
`_deps/*-build/*.a` under the shared cache was a wasm archive;
the next native `scripts/build-tflite-c.sh` (unless run with
`--clean`) would try to link wasm objects into a native binary
and fail.

### The fix

Two axes:

1. **`FETCHCONTENT_BASE_DIR=$BUILD_DIR/_deps`** (per-build).
   `_deps/xxx-build/` stays under each toolchain's own build
   tree. `LITERT_DEPS_DIR` default now points at
   `$BUILD_DIR/_deps`, not `$NATIVE_BUILD/_deps`.
2. **`FETCHCONTENT_SOURCE_DIR_<UPPER>=$NATIVE_BUILD/<dep>`** for
   every FetchContent-declared dep. Sources — including any
   patches we applied to the native tree — stay shared. The wasi
   build reads the patched source at the native tree's path;
   compile output lands in the wasi build's own `_deps/`.
   FetchContent's populate step short-circuits (source dir
   already exists at the pinned path) so no re-download or
   re-clone happens.

Enumerated 11 deps pinned via `FC_DEPS` in the script:

| Dep         | `FETCHCONTENT_SOURCE_DIR_<UPPER>` |
|-------------|-----------------------------------|
| abseil-cpp  | `ABSEIL-CPP`                      |
| cpuinfo     | `CPUINFO`                         |
| eigen       | `EIGEN`                           |
| farmhash    | `FARMHASH`                        |
| fft2d       | `FFT2D`                           |
| flatbuffers | `FLATBUFFERS`                     |
| gemmlowp    | `GEMMLOWP`                        |
| ml_dtypes   | `ML_DTYPES`                       |
| protobuf    | `PROTOBUF`                        |
| ruy         | `RUY`                             |
| xnnpack     | `XNNPACK`                         |

`tensorflow` (also FetchContent-declared) is bypassed by the
existing `-DTENSORFLOW_SOURCE_DIR=$TENSORFLOW_SRC` arg, so no pin
needed there.

`pthreadpool-source`, `FP16-source`, `FXdiv-source`, `kleidiai-source`
are populated by nested `execute_process(cmake)` (not FetchContent);
existing symlinks from `$BUILD_DIR/<name>` to `$NATIVE_BUILD/<name>`
still cover those.

### Verification (Part A)

- Cleaned native `_deps/*-build/*-subbuild/`, rebuilt native from
  source. libXNNPACK.a is `mach-o arm64`.
- Ran wasi build (`bash scripts/build-wasi-sdk.sh --with-xnnpack`).
  Wasi libXNNPACK.a lands at
  `$BUILD_DIR/_deps/xnnpack-build/libXNNPACK.a` (per-build);
  native `_deps/xnnpack-build/libXNNPACK.a` remains
  `mach-o arm64` (checked via `file`).
- Ran native incremental (`bash scripts/build-tflite-c.sh`)
  without any `rm -rf`. Succeeds cleanly. libXNNPACK.a still
  native-format. (Incremental step does re-link some archives
  because patch apply/revert touches source mtimes in the shared
  native tree; this is a mild efficiency cost, not a correctness
  regression — no wasm objects ever appear under
  `$NATIVE_BUILD/_deps/`.)
- Ran wasi incremental → no rebuild triggered, all wasm archives
  intact.

Both orderings work: native → wasi → native, and wasi → native →
wasi. In every ordering, `file $NATIVE_BUILD/_deps/xnnpack-build/libXNNPACK.a`
reports `current ar archive` / member `file format mach-o arm64`.

## Part B — wasi threads variant

### Rationale

The single-threaded wasi-sdk-p2 build (Phase 3b) uses pthreadpool's
`src/shim.c` — zero parallelism, all work on the main wasm thread.
Real inference throughput needs real threads. wasi-sdk 33 ships the
`wasm32-wasip1-threads` sysroot with `libpthread.a`; we target that.

### Triple choice: `wasm32-wasip1-threads` (not `wasm32-wasip2-threads`)

Task description called this `wasm32-wasip2-threads`; the wasi-sdk
here (`~/wasi-sdk/share/wasi-sysroot/lib/`) ships only:

```
wasm32-wasi/           # deprecated
wasm32-wasi-threads/   # deprecated
wasm32-wasip1/
wasm32-wasip1-threads/ # <-- this one
wasm32-wasip2/         # single-threaded target we already use
```

There is **no** `wasm32-wasip2-threads/` sysroot. The only shipped
cmake toolchain files are `wasi-sdk-{p1,p2,p3,pthread}.cmake`;
`wasi-sdk-pthread.cmake` targets the deprecated
`wasm32-wasi-threads`. We target `wasm32-wasip1-threads` directly —
matches the ExecuTorch peer's choice and its documented rationale.

### New toolchain

`cmake/wasi-sdk-toolchain-threads.cmake`. Same shape as the
single-threaded toolchain, replaces the
`include(wasi-sdk-p2.cmake)` line with direct compiler / target
selection. Adds `-pthread` to
`CMAKE_{C,CXX,EXE_LINKER}_FLAGS_INIT` so try_compile /
check_include_file probes see the threads flag; wasi-sdk clang's
`-pthread` handles the sysroot switch to
`wasm32-wasip1-threads/`, target features
`+atomics +bulk-memory +mutable-globals +sign-ext`, wasm-ld
`--shared-memory`, and `-lpthread` auto-link. Sets
`PTHREADPOOL_WASI_THREADS=ON` as a CMake cache var so patch 0010
selects the real threaded impl. Same emulation gates
(`LITERT_WASI_EMULATE_*`, `LITERT_XNNPACK_NO_FILE_MAPPING`) as
the single-threaded wrapper.

### Patches ported from ExecuTorch peer

| Peer patch | Ported? | Reason |
|------------|---------|--------|
| `0020-pthreadpool-wasi-threads-real-impl.patch` | **Yes, as `0010`** | Same target (`pthreadpool/CMakeLists.txt`), same shape — widen the `IF(EMSCRIPTEN OR WASI)` gate to fall through under `WASI AND PTHREADPOOL_WASI_THREADS`, skip `FIND_PACKAGE(Threads)` under WASI (wasi-sdk clang's `-pthread` handles it), and add WASI to the `TARGET_COMPILE_OPTIONS(pthreadpool PUBLIC -pthread)` allowlist. Minor context adjustments for LiteRT's pthreadpool pin (`02460584c609`) and for the 4-line rationale comment patch 0006 introduced. |
| `0021-threadpool-wasi-threads-env-num-threads.patch` | **No** | Patches ExecuTorch's `extension/threadpool/threadpool.cpp` — that file does not exist in LiteRT. LiteRT's XNNPACK delegate manages its own threadpool via the TFLite delegate C API and reads the thread count from `TfLiteXNNPackDelegateOptions.num_threads`, plumbed by the host component in Phase 4+. No LiteRT-side patch needed for the equivalent behavior; the host Phase 4+ component surfaces the tuning knob via WIT. |

Peer patches 0001-0011 that are XNNPACK/pthreadpool/cpuinfo shared
already ported in Phase 3b (0003-0007). ExecuTorch-tree-only peer
patches (0001, 0002, 0003, 0008, 0010, 0011) have no LiteRT
analog — same accounting as Phase 3b.

### New build-script flag

`scripts/build-wasi-sdk.sh --threads` routes to the new toolchain,
per-build dir at `$LITERT_SRC/cmake_build_wasi_sdk_threads/`. All
Part A `_deps/` isolation applies to both variants — each build
still has its own `_deps/` (single-threaded and threaded do not
share).

### Verification (Part B)

Threaded build (`bash scripts/build-wasi-sdk.sh --threads --with-xnnpack`):

- All five deliverables produced, every archive `file format wasm`.
- `libpthreadpool.a` contains `portable-api.c.obj` + `memory.c.obj`
  + `pthreads.c.obj` (real threaded impl) — verified via
  `llvm-ar t`. Single-threaded variant's archive contains
  `shim.c.obj` only.
- `llvm-nm libpthreadpool.a` on the threaded variant shows
  unresolved `pthread_create`, `pthread_join`, `pthread_mutex_*`,
  `pthread_cond_*` — resolves against `libpthread.a` at final
  consumer link (the wasm-sdk sysroot lookup switches to
  `wasm32-wasip1-threads/` automatically when `-pthread` is on
  the link line). Single-threaded variant has zero `pthread_*`
  unresolved symbols.
- Native tree still untouched (Part A guarantees); both wasi
  toolchains coexist under separate `_deps/` trees.

## Bonus: patch-application fix

While debugging Part B, discovered `git apply` inside the LiteRT
tree was silently skipping every patch whose target dir is
untracked in LiteRT's index (`pthreadpool-source`, `FP16-source`,
`kleidiai-source`, `FXdiv-source`, etc. — all populated post-hoc
by cmake's ExternalProject dance, never committed). git prints
`Skipped patch 'CMakeLists.txt'` when invoked in that mode; the
build script's `git apply --check` returned 0 (git treats "skipped"
as non-failure), so the wrapper thought the patch applied.

Effect on Phase 3b: patch 0006's shim-selection was **never
active** — the wasip2 build was compiling `pthreads.c` +
`memory.c` + `portable-api.c` and producing a `libpthreadpool.a`
with unresolved `pthread_create` / `pthread_join` symbols. Nobody
hit this because Phase 3b produced only static archives; no
consumer has linked against them yet. Phase 4+ would have
tripped the link-time error immediately.

Fix: prefix every `git apply` / `git apply --check` in
`scripts/build-wasi-sdk.sh` with `--git-dir=/dev/null`. This
detaches the invocation from the surrounding LiteRT repo context,
so git-apply treats each target as a bare working tree and
actually applies the patch. Works uniformly for git-repo targets
(xnnpack has its own `.git`; explicitly overriding to
`/dev/null` still lets git-apply read the diff and modify the
files) and non-git target dirs (pthreadpool-source, etc. — no
`.git` at all).

Effect on Phase 3c:
- Single-threaded wasi: `libpthreadpool.a` shrinks from 63,942 B
  (patched Phase-3b-lie: real threads impl with unresolved
  pthread_*) to 14,170 B (real shim, zero pthread_ refs).
- Threaded wasi: `libpthreadpool.a` = 63,490 B (real threads
  impl, correct target).

## Artifact sizes

Measured after fresh clean rebuilds of each variant.

| Artifact                                             | wasip2 (single-thread) | wasip1-threads |
|------------------------------------------------------|-----------------------:|---------------:|
| `libtensorflowlite_c.a`                              | 222,508 B              | 222,470 B      |
| `tensorflow-lite/libtensorflow-lite.a`               | 6,144,296 B            | 6,147,050 B    |
| `_deps/xnnpack-build/libXNNPACK.a`                   | 1,170,680 B            | 1,172,420 B    |
| `pthreadpool/libpthreadpool.a`                       | 14,170 B (`shim.c.o`)  | 63,490 B (`portable-api.c.o` + `memory.c.o` + `pthreads.c.o`) |
| `tensorflow-lite/libxnnpack-delegate.a`              | 393,138 B              | 393,850 B      |

XNNPACK symbol count (both variants): 2,888 `xnn_*` symbols.

pthreadpool archive member list:

- Single-thread: `shim.c.obj` only
- Threads: `portable-api.c.obj`, `memory.c.obj`, `pthreads.c.obj`
  (real pool + `pthread_create` etc. as undefined symbols to be
  resolved against libpthread at final link)

## Deferred / not addressed

- **Threaded runtime smoke test.** Producing the archives is
  correctness-under-cmake; actual wasmtime `-S threads` runtime
  smoke lands with Phase 4+ when the litert-runtime-wasm
  component consumes the archives.
- **`EXECUTORCH_NUM_THREADS`-style env var for LiteRT.** LiteRT's
  XNNPACK delegate takes `num_threads` via its options struct,
  not an env var, so nothing to port from peer 0021. The host
  Phase 4+ component will surface the tuning knob via WIT.
- **kleidiai integration under wasi.** LiteRT's XNNPACK pin
  pulls KleidiAI, but XNNPACK's kleidiai lane fires only on
  `aarch64`; under wasm32 the delegate falls back to portable
  scalar / SIMD128 microkernels. No wasi-side work needed unless
  we later target a wasm-native-aarch64-cross backend.

## Repos + pins (delta from Phase 3b)

| Repo | Pin | Notes |
|------|-----|-------|
| LiteRT | HEAD unchanged | Same as Phase 3b. |
| XNNPACK | `8388bd7869` (unchanged) | Patches 0003-0005 unchanged. |
| pthreadpool | `02460584c609` (unchanged) | Patch 0006 unchanged; patch 0010 applies cleanly on top of 0006. |
| cpuinfo | `8ce83db8580` (unchanged) | Patch 0007 unchanged. |
| FP16 | `0a92994d729` (unchanged) | No patch. |
| FXdiv | (unchanged) | No patch. |
| wasi-sdk | 33.0+m at `~/wasi-sdk` | Also uses the previously-unused `wasm32-wasip1-threads` sysroot for the threads variant. |
