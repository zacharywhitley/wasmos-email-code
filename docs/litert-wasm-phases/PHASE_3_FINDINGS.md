# Phase 3 Findings — wasi-sdk build of libtensorflowlite_c.a

Phase 3 lands the C++ toolchain work needed for the LiteRT-to-wasm
lane: bring up a `libtensorflowlite_c.a` static archive under
wasi-sdk (`wasm32-wasip2`), enumerate the emscripten-vs-wasi patch
surface, and record it under `patches/`. Rust-workspace wiring +
component wrapping + host + bench are all Phase 4+.

## Status

- **Base build (XNNPACK OFF, MMAP OFF): PASSES**
  - `libtensorflowlite_c.a`: **222,508 bytes** (thin C-ABI wrapper,
    4 `.cc` sources)
  - `libtensorflow-lite.a`: **6,143,754 bytes** (fat interpreter +
    kernels + delegates, reference kernels only)
  - Both verified `file format wasm` via
    `~/wasi-sdk/bin/llvm-objdump -h`. Clean-slate reproducible:
    `bash scripts/build-wasi-sdk.sh --clean` produces the same bytes.
- **XNNPACK on wasi-sdk: DEFERRED** to Phase 3b. Configure fires
  `Unrecognized CMAKE_SYSTEM_NAME value "WASI"` from XNNPACK's own
  `CMakeLists.txt:411` — same class of block the ExecuTorch peer
  landed patches 0004-0010 for. Not worth ratholing on in Phase 3
  when the reference-kernels build already unblocks Phase 4.
  See §"XNNPACK deferred" below.

## wasi-sdk version + toolchain flags

| Item | Value |
|------|-------|
| wasi-sdk | `33.0+m` at `~/wasi-sdk` (already installed by the ExecuTorch peer) |
| llvm | `22.1.0` (bundled) |
| wasi-libc | `161b3195fc25` |
| Target triple | `wasm32-wasip2` (single-threaded) |
| CMake toolchain | `cmake/wasi-sdk-toolchain.cmake` → includes wasi-sdk's `share/cmake/wasi-sdk-p2.cmake` |
| C++ posture | `-fno-exceptions -fno-rtti` (wasi-sdk's default sysroot is noeh — throw paths link-error otherwise) |
| Emulation shims linked | `-lwasi-emulated-signal`, `-lwasi-emulated-process-clocks`, `-lwasi-emulated-getpid` |
| Emulation shims NOT linked | `-lwasi-emulated-mman` — avoided via CMake toggles (see below); anonymous mmap unsupported by shim regardless |

The four `LITERT_WASI_EMULATE_*` toolchain options are declared in
`cmake/wasi-sdk-toolchain.cmake`; the build script toggles the three
needed for base build via `-DLITERT_WASI_EMULATE_{SIGNAL,PROCESS_CLOCKS,GETPID}=ON`.
Injection uses `CMAKE_{C,CXX,EXE_LINKER}_FLAGS_INIT` so `check_include_file`
probes see the defines.

### Why p2 not p2-threads

Base build target chosen was `wasm32-wasip2` (single-threaded). The
XNNPACK delegate is the sole reason to consider `wasm32-wasip2-threads`
— pthreadpool spawns threads at delegate init. Base tflite interpreter
+ reference kernels compile clean under p2 without any pthreadpool
touch. Phase 3b will decide p2-vs-p2-threads after landing the XNNPACK
patch surface.

## Toggle discipline: prefer CMake toggles over shim linkage

The build script uses **three orthogonal knobs** to route around wasi
gaps without linking full syscall shims:

| Knob | Effect |
|------|--------|
| `-DTFLITE_ENABLE_MMAP=OFF` | Swaps `compiler/mlir/lite/mmap_allocation.cc` for `mmap_allocation_disabled.cc` — file-backed model loading falls back to a `read`-into-`std::vector` path. Skips one mman-touching TU. |
| `-DTFLITE_ENABLE_XNNPACK=OFF` | Base build. Skips the entire XNNPACK graph + pthreadpool + FP16 + cpuinfo dependency chain. |
| Patch 0002 (`-DTFLITE_MMAP_DISABLED`) | For the ONE remaining mman-touching header in the enabled build (`kernels/internal/optimized/fully_connected_4bit.h`), route through its `new uint8_t[]` fallback for the 4-bit fully-connected op's prepacked-weight scratch cache. |

Result: the wasi build never touches `<sys/mman.h>` — no
`-D_WASI_EMULATED_MMAN` needed, no `-lwasi-emulated-mman` linked, no
runtime confusion about what mmap actually does under wasi (the shim
only supports file-backed maps; anonymous maps return `MAP_FAILED`).

## Patches landed (delta from Phase 2.5b's `0001-`)

| Patch | Purpose | Load-bearing? |
|-------|---------|---------------|
| `0001-tflite-c-cmakelists-litert-layout.patch` | (Phase 2.5b) Fix `TF_SOURCE_DIR` / `TFLITE_SOURCE_DIR` for the LiteRT repo layout. | YES — configure fails without it (same as native build). |
| `0002-tflite-cmakelists-wasi-mmap-disabled.patch` | Add `-DTFLITE_MMAP_DISABLED` when `CMAKE_SYSTEM_NAME=WASI`, mirroring the existing Windows branch at `tflite/CMakeLists.txt:248-253`. | YES — `fully_connected.cc` fails to compile without it (6 undeclared-identifier errors from `mman.h` `#error` + `mmap` / `munmap` / `PROT_*` / `MAP_*` symbols). |

Both patches applied at build start via `git apply` and reverted on
any exit path via `trap` + `git checkout --`. `~/git/LiteRT/` stays
clean between builds. `git status` after failed and successful builds
confirmed no residue.

## Warm-cache reuse

Zero re-downloads. The build script reuses caches populated by the
native Phase 2.5b build:

| Cache | Source | Reused via |
|-------|--------|-----------|
| `_deps/` (FetchContent) | `~/git/LiteRT/cmake_build_c_api/_deps` (~77 MB after cleanup; ~1.5 GB was populated in Phase 2 initial probe) | `-DFETCHCONTENT_BASE_DIR=…` + `-DFETCHCONTENT_UPDATES_DISCONNECTED=ON` |
| `tensorflow-src/` | `~/git/LiteRT/cmake_build_c_api/tensorflow-src` (962 MB) | `-DTENSORFLOW_SOURCE_DIR=…` (short-circuits FetchContent_Populate) |
| Per-dep source dirs (`abseil-cpp`, `cpuinfo`, `eigen`, `farmhash`, `flatbuffers`, `gemmlowp`, `kleidiai`, `ml_dtypes`, `protobuf`, `ruy`, plus FetchContent-Declared XNNPACK deps `FP16`, `FXdiv`, `pthreadpool`) | Native build's top-level `cmake_build_c_api/<dep>` dirs | Symlinked into `$BUILD_DIR/<dep>` before configure. Native build populates them at `SOURCE_DIR "${CMAKE_BINARY_DIR}/<dep>"`, which is build-dir-scoped — symlinking sidesteps re-populate. |
| Host `flatc` binary | `~/git/LiteRT/cmake_build_c_api/flatbuffers-flatc/bin/flatc` (Mach-O arm64) | `-DTFLITE_HOST_TOOLS_DIR=…` — `tflite/CMakeLists.txt:96-118` requires a host-built flatc under `CMAKE_CROSSCOMPILING`. |

Clean-build wall time: ~90 seconds on Apple Silicon at `JOBS=4`
(vs. 14 min cold for the initial native probe).

## Build sequence traced

Six iterations, cataloged in `~/../scratchpad/build-{01..06}.log`:

1. **cross-compile flatc demand.** `tflite/CMakeLists.txt:99` fires
   `FATAL_ERROR: some tools need to be available to run on the host
   (current required tools: flatc)`. Fixed by threading
   `-DTFLITE_HOST_TOOLS_DIR=$HOME_TOOLS_DIR` and locating the
   Mach-O `flatc` produced by the native build.
2. **abseil `<csignal>` include.** `absl/debugging/internal/examine_stack.cc`
   → `<csignal>` → wasi's `signal.h` `#error`s. Fixed by
   `LITERT_WASI_EMULATE_SIGNAL=ON` (toolchain option adds
   `-D_WASI_EMULATED_SIGNAL` at flag-init time so probes see the define,
   and `-lwasi-emulated-signal` at link time).
3. **FetchContent update on stale subbuild.** Farmhash subbuild's
   `.git` prefix was GC'd; the update step's `git rev-parse HEAD`
   fatal'd. Setting `FETCHCONTENT_UPDATES_DISCONNECTED=ON` was
   insufficient (LiteRT's `OverridableFetchContent` re-runs the
   populate). Fix: symlink the already-populated `SOURCE_DIR` from
   native build into `$BUILD_DIR/<dep>`; the module wrapper detects
   the existing dir and skips repopulate.
4. **anonymous mmap in `fully_connected_4bit.h`.** Header includes
   `<sys/mman.h>` unconditionally (guarded on
   `#ifndef TFLITE_MMAP_DISABLED`). wasi `mman.h` `#error`s + the
   scratch-cache allocator uses `MAP_ANONYMOUS`, which the wasi
   emulation shim doesn't support. Fixed via patch 0002 which extends
   the Windows-only `TFLITE_MMAP_DISABLED` compile-define block to
   also fire when `CMAKE_SYSTEM_NAME=WASI`.
5. **Link success.** `libtensorflowlite_c.a` (222 KB) + fat
   `libtensorflow-lite.a` (6.0 MB) built, both `file format wasm`.

## XNNPACK deferred

Attempted `--with-xnnpack` in build-07.log. Two immediate blockers
before reaching any pthreadpool territory:

1. **FP16 download extract failure.** `FP16-download` runs an
   `ExternalProject_Add`-style download-then-extract step; the extract
   step failed to rename the temp dir to `FP16-source`. Unrelated to
   wasi — cache-state issue after `--clean`; would fix with a symlink
   pre-pass or by pinning `FP16_SOURCE_DIR` at configure. Not landed
   because…
2. **XNNPACK CMakeLists rejects `CMAKE_SYSTEM_NAME=WASI`.** Line 411:
   `MESSAGE("Unrecognized CMAKE_SYSTEM_NAME value \"WASI\"")`. XNNPACK
   knows Android/Linux/macOS/Windows/iOS/Emscripten — not WASI. Same
   class of block the ExecuTorch peer landed patches 0004 (widen
   XNNPACK's cmake wasm gates) and 0005 (add `wasm_simd128.h` include
   for a vcvt kernel). LiteRT's XNNPACK vendor is expected to need
   the same shape — cross-port + verify.

The full XNNPACK-under-wasi patch surface on the ExecuTorch peer is
seven patches (0004-0010) plus two thread-flavor patches (0020, 0021)
for `wasm32-wasip2-threads`. All of them cross-port to LiteRT because
LiteRT vendors the same upstream XNNPACK source. That's Phase 3b work
— split from Phase 3 to keep the base build a shippable milestone.

Under the phased rollout, Phase 4 (component wrap + host wiring) can
begin against the reference-kernels-only build; XNNPACK is a
performance optimization, not a correctness gate.

## Success-criteria check

| Criterion | Result |
|-----------|--------|
| `libtensorflowlite_c.a` produced under wasi-sdk | PASS (222,508 bytes) |
| `libtensorflow-lite.a` produced under wasi-sdk | PASS (6,143,754 bytes) |
| Both wasm-format (verified `llvm-objdump -h`) | PASS |
| `cargo check --workspace` (stub) still green | PASS |
| `cargo check --workspace` with `LITERT_LIB_DIR` (native linked) still green | PASS |
| `cargo build --target wasm32-wasip1 --workspace` still green | PASS |
| `~/git/LiteRT/` clean after every build (trap discipline) | PASS |
| Warm caches respected (no re-downloads) | PASS (~90 s clean rebuild) |
| XNNPACK-under-wasi | DEFERRED to Phase 3b — see §"XNNPACK deferred" |

## Files changed

- `cmake/wasi-sdk-toolchain.cmake` (new — replaces Phase-1
  stub with real toolchain wrapper)
- `scripts/build-wasi-sdk.sh` (rewritten — replaces Phase-1 stub with
  real build recipe: numeric-prefix patch enumeration, warm-cache reuse
  via symlink + `FETCHCONTENT_BASE_DIR` + `TENSORFLOW_SOURCE_DIR` +
  `TFLITE_HOST_TOOLS_DIR`, `--with-xnnpack` optional second pass)
- `patches/0002-tflite-cmakelists-wasi-mmap-disabled.patch` (new)
- `patches/README.md` (updated: series table + apply-order note)
- `docs/PHASE_3_FINDINGS.md` (this file)

## Phase 4 open questions

Deferred to the cognition-side integration lane:

- **Static-only ABI.** `libtensorflowlite_c.a` under wasi-sdk-p2 is
  static-only (no dynamic linker). The Rust `litert-runtime-native`
  crate assumes shared linking on host. For wasi, the wrapper crate
  needs a `#[cfg(target_family = "wasm")]` branch that links the
  static archive + all its transitive dependencies. Concretely:
  `-l static=tensorflowlite_c -l static=tensorflow-lite` plus every
  dep archive under `_deps/*-build/`. Suggest a `build.rs`
  archive-glob discipline or a single super-archive
  `libtensorflowlite_c_all.a` produced by a post-link `ar` step.
- **Component wrapping.** The wasm satisfier
  `wasi-nn-litert-component` needs to link this static archive from
  cargo-component. cargo-component under wit-bindgen-rt `0.44` can
  drive wasi-sdk-flavored static libs through `build.rs` +
  `println!("cargo:rustc-link-arg=...")`. Same shape as the
  ExecuTorch peer's Phase-2 component wire-up (see
  `~/git/executorch-wasm/crates/wasi-nn-executorch-component/`).
- **Host wiring.** `browser:webgpu` gets attached through the
  `ml-drift` delegate arm — Phase 5, not Phase 4. Phase 4 wires the
  `cpu` arm (reference kernels) end-to-end through wasmtime.
- **Bench.** `litert-bench-native` runs on the native `.dylib`; the
  wasm-side bench needs a `wasmtime run`-driven analog. Cognition's
  `inference-bench` framework already carries this shape for the
  ORT/TVM/ExecuTorch lanes; the LiteRT bench arm is a new
  `--engine litert-wasm` register.

## Deferred to Phase 3b (before Phase 4 fully closes)

- **XNNPACK on wasi-sdk-p2.** Cross-port the ExecuTorch peer's
  patches 0004-0010 (XNNPACK cmake widen, vcvt include fix,
  emscripten-header-guards widen, pthreadpool guard, weights-cache
  exception guard, cpuinfo widen, threadpool skip cpuinfo init).
- **XNNPACK on wasi-sdk-p2-threads (real threads).** Cross-port
  patches 0020-0021 (real pthreadpool impl + thread-count env var).
- **FP16 download-cache pre-populate.** Extend the symlink pre-pass
  to also symlink `FP16-source/`, `FXdiv-source/`, `pthreadpool-source/`
  and set `FP16_SOURCE_DIR`/etc. explicitly.

Both work items are self-contained and can proceed in parallel with
Phase 4's cognition-side integration.

## Repos + pins (delta from Phase 2.5b)

| Repo | Pin | Notes |
|------|-----|-------|
| LiteRT | HEAD `f6745779` (unchanged) | Patch 0001 (Phase 2.5b) + patch 0002 (Phase 3) apply cleanly on this HEAD. |
| wasi-sdk | 33.0+m at `~/wasi-sdk` | Reused from ExecuTorch peer install; no new install step needed. |
| Everything else | unchanged from Phase 2.5b | |
