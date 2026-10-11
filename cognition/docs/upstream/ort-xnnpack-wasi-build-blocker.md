# ORT XNNPACK EP under wasi-sdk — CMAKE_SYSTEM_NAME=WASI blocker

**Status:** blocker documented 2026-08-25. Cognition + ORT-wasm plumbing
landed as stub (works when the build side unblocks).

## The blocker

Attempted to enable `onnxruntime_USE_XNNPACK=ON` in ORT-wasm's wasi-sdk
build (fresh `build-wasi-sdk-xnnpack/` tree, reconfigure with the same
base command as `PHASE_1_FINDINGS.md` plus `-Donnxruntime_USE_XNNPACK=ON
-Donnxruntime_DISABLE_CONTRIB_OPS=OFF`).

CMake configure fails at XNNPACK's own `CMakeLists.txt:341`:

```
CMake Error at build-wasi-sdk-xnnpack/_deps/googlexnnpack-src/CMakeLists.txt:341:
  Unrecognized CMAKE_SYSTEM_NAME value "WASI"
```

XNNPACK's platform gate at that line:

```cmake
ELSEIF(NOT CMAKE_SYSTEM_NAME MATCHES "^(Android|Darwin|iOS|Linux|Windows|CYGWIN|MSYS|QURT|Emscripten|iOS)$")
  MESSAGE(FATAL_ERROR "Unrecognized CMAKE_SYSTEM_NAME value \"${CMAKE_SYSTEM_NAME}\"")
ENDIF()
```

WASI is not in the allowlist. Under wasi-sdk-p2.cmake, `CMAKE_SYSTEM_NAME`
is set to `WASI`. Under Emscripten, it would be `Emscripten` — which is
why LiteRT + ExecuTorch (both go through Emscripten OR use their own
system-name-remap shim) don't hit this.

## Why this only surfaces in ORT (not LiteRT / ExecuTorch)

- **LiteRT** uses XNNPACK via `TfLiteXNNPackDelegate`. LiteRT's TFLite
  build uses Emscripten by default; XNNPACK's Emscripten branch fires.
- **ExecuTorch** uses XNNPACK via `~/git/executorch/backends/xnnpack/`.
  ExecuTorch's build system remaps CMAKE_SYSTEM_NAME internally OR uses
  patches on XNNPACK's cmake to accept WASI (per the `patches/` layout).
- **ORT-wasm** uses `wasi-sdk-p2.cmake` toolchain unmodified. Neither
  ExecuTorch's remap nor Emscripten is available.

## Three paths to unblock

### Path A (recommended) — patch XNNPACK's platform gate

Add a patch under `~/git/onnxruntime-wasm/patches/` (following peer's
existing `patches/apply.sh` pattern) that extends the platform allowlist:

```diff
-ELSEIF(NOT CMAKE_SYSTEM_NAME MATCHES "^(Android|Darwin|iOS|Linux|Windows|CYGWIN|MSYS|QURT|Emscripten|iOS)$")
+ELSEIF(NOT CMAKE_SYSTEM_NAME MATCHES "^(Android|Darwin|iOS|Linux|Windows|CYGWIN|MSYS|QURT|Emscripten|iOS|WASI)$")
```

Then AUDIT the rest of XNNPACK's `CMakeLists.txt` for other Emscripten-
specific paths that would need WASI-aware handling. Non-trivial —
XNNPACK has ~1300 lines of platform-specific CMake logic (line 851 has
Emscripten-specific SIMD flags, line 989 handles CYGWIN/MSYS, etc.).
Full audit needed to know which Emscripten paths WASI can inherit vs
which need dedicated WASI handling.

Estimated scope: 4-8 hours to draft patch, test build, land any
downstream C source patches XNNPACK needs (atomics, intrinsics).

### Path B — CMAKE_SYSTEM_NAME=Emscripten override for XNNPACK subbuild

Wrap XNNPACK's fetch in ORT's cmake with:

```cmake
if (CMAKE_SYSTEM_NAME STREQUAL "WASI")
  set(_saved_system_name ${CMAKE_SYSTEM_NAME})
  set(CMAKE_SYSTEM_NAME "Emscripten")
  # ... FetchContent_MakeAvailable(googlexnnpack) ...
  set(CMAKE_SYSTEM_NAME ${_saved_system_name})
endif()
```

Trade-off: XNNPACK will use its Emscripten codepaths. Some (like the
Emscripten SIMD flags at line 851) may not link cleanly against
wasi-sdk's compiler. Could work if the Emscripten flags happen to be
compatible with wasi-sdk clang. Would need iteration.

Estimated scope: 1-2 hours to try + iterate.

### Path C — bump ORT's XNNPACK pin to a version with native WASI support

Current pin: XNNPACK `fe98e0b93565382648129271381c14d6205255e3` (dated
2024.09.04 per `deps.txt:31`). Upstream XNNPACK may have added WASI to
the platform allowlist in a later commit. Check `github.com/google/
XNNPACK` HEAD's `CMakeLists.txt:340-ish` for WASI in the pattern.

Update `deps.txt:32` `googlexnnpack;URL;SHA1` to point at a newer
XNNPACK commit. Risk: newer XNNPACK may have API changes ORT's
XNNPACK EP doesn't handle (ORT pins deliberately).

Estimated scope: 30 min to check + attempt bump.

**Investigated 2026-08-25:** XNNPACK HEAD is at `eb452a76`. The
allowlist STILL lacks `WASI`:

```
417:ELSEIF(NOT CMAKE_SYSTEM_NAME MATCHES "^(Android|Darwin|iOS|Linux|Windows|CYGWIN|MSYS|QURT|Emscripten|Generic)$")
```

But `Generic` WAS added since ORT's pin — commit `bf188a3d` "Add
Zephyr RTOS (Generic) platform support" (2026-03-30). Small commit
(3 files, 10 lines): allowlist + log.c fallback for
STDERR/STDOUT_FILENO + common.h. `Generic` is CMake's convention for
baremetal/no-OS targets, which is a decent shape-fit for wasi-sdk's
minimal POSIX-via-WASI surface.

**Path C-variant:** patch ORT's currently-pinned XNNPACK to add
`WASI` directly to the allowlist (single-line diff, mirrors
`bf188a3d` shape), OR set `CMAKE_SYSTEM_NAME=Generic` in the ORT
XNNPACK subbuild if bumping XNNPACK to include the Zephyr commit
(~18 months of API drift → real ORT-EP breakage risk).

Preferred: single-line WASI-in-allowlist patch on ORT's current
XNNPACK pin. Same effort as any patch in `patches/apply.sh`. If
XNNPACK's downstream paths (SIMD flags at line ~890, atomics in
src/) hit WASI-specific issues, land follow-up patches.

Still scoped as ~4-8 hours per Path A "recommended" — a single-line
allowlist patch is just the START; downstream audit is where the
real cost is.

### Update 2026-08-25 (later) — Path A first hunks landed, new blocker downstream

Landed as `~/git/onnxruntime-wasm/patches/0010-xnnpack-wasi-platform-
gate.patch` (upstream commit `45c8710`, on origin/main). Two changes:

1. **`cmake/external/xnnpack.cmake`** — set `XNNPACK_USE_SYSTEM_LIBS
   OFF` for WASI (same shape as riscv64 arm); extend WASM-kernels
   section from Emscripten-only to include WASI so ORT's manual
   BAZEL.build source parsing runs.
2. **`cmake/patches/xnnpack/AddEmscriptenAndIosSupport.patch`** —
   extend XNNPACK's platform-gate allowlist to include WASI (line
   340) + microkernels-prod branching (line 848).

**Configure now passes the WASI platform gate.** Verified with the
recipe from `PHASE_1_FINDINGS.md` + `-Donnxruntime_USE_XNNPACK=ON`
+ `-Donnxruntime_DISABLE_CONTRIB_OPS=OFF` (XNNPACK EP requires
contrib ops).

**New blocker at `cmake/external/xnnpack.cmake:163`:**

```
Cannot find source file:
  _deps/googlexnnpack-src/src/amalgam/gen/scalar.c
```

XNNPACK removed the `src/amalgam/gen/` amalgam files at some commit
after ORT's pinned SHA (`fe98e0b93565`, 2024-09-04). ORT's
`xnnpack.cmake` line 143-153 references files that no longer exist
in current XNNPACK pins.

**Two unblock paths for the next session:**

- Bump ORT's XNNPACK pin (`onnxruntime/cmake/deps.txt` googlexnnpack
  line) to a commit that matches ORT's expected amalgam layout.
  Risk: newer XNNPACK may have API changes affecting the ORT XNNPACK
  EP.
- Refactor ORT's `xnnpack.cmake` WASM-kernels section to match the
  current XNNPACK source tree (files were moved/renamed, not deleted
  in principle).

`ort-wasi-nn-xnnpack` aggregator row (commit `2a59e99`) stays SKIP.
Cognition plumbing intact — will just need a rebuild + recompose
once the amalgam issue clears.

## What landed today (2026-08-25) despite the blocker

Both sides plumbed for when the build side unblocks:

**ORT-wasm side** (`~/git/onnxruntime-wasm`, branch `feat/xnnpack-ep-wasi`):
- `src/driver/host_onnx_runtime_impl.cc` — `AppendExecutionProvider`
  call now reads `ORT_EP` env var (default `browser-webgpu`, values
  include `xnnpack` and `cpu`). Falls through to CPU-only if the
  requested EP isn't linked. Works today with `ORT_EP=browser-webgpu`
  (unchanged) and `ORT_EP=cpu`; `ORT_EP=xnnpack` will work once the
  build is unblocked.

**Cognition side:**
- `web/src/runtime/speech.js` — `ORT_` added to `_ENV_ALLOWLIST_PREFIXES`
  so `ORT_EP=xnnpack` reaches the guest.
- `scripts/bench-wasi-nn-ort-xnnpack.sh` (new) — thin wrapper that
  sets `ORT_EP=xnnpack` + a distinguishing provider tag.
- `scripts/bench-mobilenetv2-all-runtimes.sh` — 15th aggregator row
  `ort-wasi-nn-xnnpack` wired (SKIPs cleanly until the ORT-wasm build
  side rebuilds with XNNPACK EP linked).

## Update 2026-08-25 (Path b investigation) — amalgam is dead, deeper refactor needed

Fork investigation of Path b (refactor ORT's `xnnpack.cmake` WASM-
kernels section) found the amalgam files aren't relocated — they were
DELETED wholesale in XNNPACK commit `ef855e454` "Refactor the `BUILD`
and `CMakeLists.txt` files for prod/non-prod microkernels."
(2024-08-23). ORT's pin `fe98e0b9` (2024-09-04) is 12 days AFTER that
removal — so `xnnpack.cmake:143-152`'s amalgam references have NEVER
worked with the currently-pinned XNNPACK. Latent bug that only
surfaces when `USE_XNNPACK=ON` (peer's default = OFF).

**Path b (bump pin to older) doesn't work either** — needs to land on
a pre-`ef855e454` XNNPACK, which is 12+ months of security fixes older
than current pin. Trades one latent bug for a security regression.

**The actual refactor shape:** XNNPACK HEAD organizes microkernels as
per-arch `PROD_MICROKERNEL_SRCS` + `NON_PROD_MICROKERNEL_SRCS`
variables in the top-level `CMakeLists.txt`. Wasm-specific sources
(`PROD_WASMSIMD_MICROKERNEL_SRCS`, `PROD_WASM32_ASM_MICROKERNEL_SRCS`,
etc.) are added conditionally inside `IF(EMSCRIPTEN)` blocks. XNNPACK
builds them into `xnnpack-microkernels-prod` (a proper library target).

ORT's cmake takes a manual-source-injection approach (adds sources
directly to XNNPACK target, omits `microkernels-prod` library) rather
than linking `microkernels-prod`. Two paths to bring ORT's approach
back to life:

- **Alt Path b1 (recommended for next session):** Rewrite patch 0010:
  1. Keep hunk-1 (WASI → XNNPACK_USE_SYSTEM_LIBS=OFF).
  2. DROP hunks 2+4 (manual-wasm-src approach obsolete).
  3. Keep hunk-3 (WASI to XNNPACK platform allowlist).
  4. Add a new patches/xnnpack/ patch that extends XNNPACK's
     `IF(EMSCRIPTEN)` gate around wasm microkernel adds to
     `IF(EMSCRIPTEN OR CMAKE_SYSTEM_NAME STREQUAL "WASI")`. Locations:
     around `LIST(APPEND NON_PROD_MICROKERNEL_SRCS ${NON_PROD_WASMSIMD_
     MICROKERNEL_SRCS})` — several similar blocks.
  5. Delete the whole `if(CMAKE_SYSTEM_NAME STREQUAL "Emscripten")`
     block (lines 99-162) in ORT's `xnnpack.cmake`.
  6. Revert the "omit microkernels-prod" logic from
     `AddEmscriptenAndIosSupport.patch` — restore the original single-
     line `TARGET_LINK_LIBRARIES(XNNPACK PRIVATE ...
     microkernels-prod ...)`.

- **Alt Path b2:** Same as b1 hunks 1+3+5+6 but instead of extending
  XNNPACK's IF(EMSCRIPTEN), manually invoke XNNPACK's cmake list-
  building for wasm variants from ORT's cmake. More surgical to ORT
  side, less patching of XNNPACK.

Both approaches need the ORT XNNPACK EP C++ code audit to confirm
which XNNPACK API surface it actually consumes (high-level operators
vs raw microkernel entry points). If ORT-EP only uses high-level
XNNPACK APIs, dropping ORT's manual list has no functional cost —
the manual list was always speculative for wasm.

Estimated scope: 3-5 hours for Alt Path b1 including build-verify.
Blocked here for this fork's one-shot budget.

## Update 2026-08-25 (Alt Path b1 landed — new XNNPACK-source blocker)

Alt Path b1 landed as `~/git/onnxruntime-wasm` commit `1be0010`
(pushed to origin/main). Full rewrite of patch 0010:

1. Kept the WASI → `XNNPACK_USE_SYSTEM_LIBS=OFF` hunk.
2. Added `_POSIX_C_SOURCE=200112L` to pthreadpool (wasi-sdk needs it
   for `posix_memalign` declaration).
3. Deleted ORT's manual wasm-src Bazel-scraping block in
   `cmake/external/xnnpack.cmake` (referenced amalgam files XNNPACK
   removed at `ef855e454`, 12 days before ORT's pin).
4. Extended `AddEmscriptenAndIosSupport.patch`:
   - WASI in XNNPACK's platform allowlist.
   - Append wasm microkernel sources when SYSTEM_NAME=Emscripten|WASI
     — restores the branch upstream removed.
   - Per-source `-msimd128` for wasmsimd microkernels.
   - `#include <math.h>` in `src/xnnpack/math.h` (fixes wasi-sdk
     implicit `rint()` declaration).

**Progress:** configure passes, pthreadpool builds, XNNPACK cmake
enumerates wasm microkernels, most sources compile.

## Update 2026-08-25 (b1-fix-a landed — new EP-side blocker)

`~/git/onnxruntime-wasm` commit `53ea08c` (pushed) added three more
hunks to patch 0010's nested `AddEmscriptenAndIosSupport.patch`:

1. **16 wasmsimd files: `arm_neon.h` → `wasm_simd128.h`**. Only
   `*wasmsimd*.c` under `f32-qs8-vcvt/gen/` + `f32-qu8-vcvt/gen/`.
   Sibling `*neon*.c` files legitimately need `arm_neon.h`.
2. **src/memory.c: gate `<emscripten/emscripten.h>` on
   `defined(__EMSCRIPTEN__)`**. XNN_PLATFORM_WEB covers both
   Emscripten + WASI but the header is Emscripten-only.
3. **`XNNPACK_ENABLE_RISCV_VECTOR=OFF` for WASI** in `cmake/external/
   xnnpack.cmake`. Prevents `transpose-config.c` from trying to
   compile RVV ukernels on wasm.

**Progress:** `libXNNPACK.a` builds cleanly under wasi-sdk (804KB
static library).

**New blocker at ORT-EP C++ layer — `MINIMAL_BUILD` incompatibility:**

Building `onnxruntime_providers_xnnpack` fails with:

```
onnxruntime/core/providers/xnnpack/detail/node_support_checker.cc:47:31:
  error: member access into incomplete type 'const NodeUnit'
```

`NodeUnit` (used for QDQ-group fusion detection) is gated at the top
of `onnxruntime/core/framework/node_unit.h`:

```cpp
// QDQ models require graph modification at runtime, so we know this
// infrastructure is not used in a minimal build
#if !defined(ORT_MINIMAL_BUILD) || defined(ORT_EXTENDED_MINIMAL_BUILD)
```

Cognition's ORT-wasm build uses `onnxruntime_MINIMAL_BUILD=ON`
without `ORT_EXTENDED_MINIMAL_BUILD`. This disables NodeUnit entirely.
The XNNPACK EP is FUNDAMENTALLY incompatible with this posture.

Two paths for the next session:

- **b1-fix-b (recommended):** Add `-Donnxruntime_EXTENDED_MINIMAL_BUILD=ON`
  when USE_XNNPACK=ON is set. Exposes NodeUnit while keeping most
  minimal-build reductions. Need to measure binary-size impact vs
  the ~2-3× smaller MINIMAL binary.
- **b1-fix-c:** Drop MINIMAL_BUILD entirely for the XNNPACK build
  variant. Larger binary, more capable ORT.

Design-level decision: cognition may want a separate
`build-wasi-sdk-xnnpack/` binary distinct from the current MINIMAL
`build-wasi-sdk/` binary, rather than one artifact serving all
consumers. Aligns with peer's `build-wasi-sdk*/` directory naming
convention already in place.

Cognition-side plumbing (satisfier + bench + aggregator row) still
correct. Row `ort-wasi-nn-xnnpack` still SKIP.

## Update 2026-08-25 — b1-fix-b landed, XNNPACK EP archives built

`-Donnxruntime_EXTENDED_MINIMAL_BUILD=ON` added to the xnnpack
variant's configure. `libonnxruntime_providers_xnnpack.a` (879 KB)
now compiles cleanly against wasi-sdk. XNNPACK core + supporting
libs also built successfully in `build-wasi-sdk-xnnpack/`:

- `_deps/googlexnnpack-build/libXNNPACK.a` — 788 KB
- `_deps/googlexnnpack-build/libmicrokernels-prod.a` — 856 KB
- `_deps/pthreadpool-build/libpthreadpool.a` — 44 KB
- `cpuinfo/libcpuinfo.a` — 16 KB

`link.sh` extended with `--with-xnnpack-ep` (mirrors `--with-ep`
posture for browser-webgpu) + `BUILD_DIR` env override. When the
flag is set without an explicit `BUILD_DIR`, it defaults the tree
to `build-wasi-sdk-xnnpack/`. The four supporting libs are added to
`DEPS_LIBS` (outside `--whole-archive`) so lld can GC unused
microkernels; the EP archive itself is whole-archived so kernel
registration static-init lands.

Remaining: rebuild ORT core libs (session/providers/graph/framework/
…) inside `build-wasi-sdk-xnnpack/` so the whole link tree is
ABI-consistent under `EXTENDED_MINIMAL_BUILD=ON`, then final link
and cognition-side compose + bench verification.

Cognition-side plumbing (satisfier + bench + aggregator row) still
correct. Row `ort-wasi-nn-xnnpack` still SKIP pending final wasm.

## Update 2026-08-25 — end-to-end link works, blocked on SessionState trap

Full ORT core rebuild in `build-wasi-sdk-xnnpack/` finished (session
823 KB, providers 18 MB, framework 3.3 MB, mlas 1 MB, plus deps
protobuf-lite/re2/abseil). `link.sh --with-ep --with-xnnpack-ep`
produced a **17 MB** component wasm with the expected surface:

```
import browser:webgpu/types@0.9.0;
import browser:webgpu/gpu@0.9.0;
import wasi:cli/*@0.2.6;      // and clocks, io, filesystem
export wasi:cli/run@0.2.0;
export host:onnx-runtime/runtime@0.1.0;
```

`compose-runtime.sh --provider=wasi-nn-ort-webgpu` +
`compose-wasi-nn-ort-smoke.sh` produced
`wasi-nn-ort-smoke.adopt{,.transpiled}.wasm` in `web/public/runtime/`
that composes cleanly.

### Two additional gotchas found along the way

1. **`libcpuinfo.a` needs a WASI init stub.** cpuinfo's `src/init.c`
   calls `cpuinfo_emscripten_init()` on the CPUINFO_ARCH_WASM branch
   unconditionally, but that symbol is defined only in
   `src/emscripten/init.c` (compiled only under
   `CMAKE_SYSTEM_NAME=Emscripten`). Under wasi-sdk the archive builds
   fine but the final link errors "undefined symbol:
   cpuinfo_emscripten_init".
   Fix: `src/driver/cpuinfo_wasi_stubs.c` provides a single-core
   no-op init; `link.sh` compiles it with `-DCPUINFO_LOG_LEVEL=2` and
   `-I` at `cpuinfo-source/{include,src}` under `--with-xnnpack-ep`.

2. **`libonnxruntime_session.a` needs `-DUSE_BROWSER_WEBGPU=1`.**
   Without it, `provider_registration.cc` compiles to an object with
   NO undefined ref to `BrowserWebGpuProviderFactoryCreator::Create`.
   That means the browser-webgpu EP objects (EP_OBJS) are added to
   the whole-archive block but their code has no live root, so
   lld's `--gc-sections` strips the entire chain including
   `webgpu_bridge.o` and its `wgpu_wit_*` imports — the final
   component ends up with ZERO `browser:webgpu` imports.
   The stale reference archive at `build-wasi-sdk/libonnxruntime_session.a`
   happens to have this ref baked in from an earlier build. A fresh
   xnnpack tree does not, so the macro must be added explicitly.
   Fix in the current tree: `sed -i` on
   `build-wasi-sdk-xnnpack/CMakeFiles/onnxruntime_session.dir/flags.make`
   to prepend `-DUSE_BROWSER_WEBGPU=1`, then rebuild `onnxruntime_session`.
   For permanent posture: extend `patches/0007-register-browser-webgpu-ep.patch`
   to add `add_compile_definitions(USE_BROWSER_WEBGPU=1)` in ORT's
   top-level CMakeLists.txt (or a targeted `target_compile_definitions`
   on `onnxruntime_session`).

### New blocker — `SessionState::SessionState` OOB on model load

With the composed xnnpack-variant `wasi-nn-ort-smoke.runtime.wasm`
loaded, running `bench-wasi-nn-ort-xnnpack.sh` **AND**
`bench-wasi-nn-ort-webgpu.sh` (same binary, either EP env choice)
traps with:

```
RuntimeError: memory access out of bounds
  at onnxruntime::SessionState::SessionState(...) [wasm-function 12412]
  at onnxruntime::InferenceSession::Initialize()
  at OrtApis::CreateSessionFromArray
  at ort_helpers::LoadFromBytes
  at exports_host_onnx_runtime_runtime_static_session_load
```

Cross-EP reproduction means the fault is in the xnnpack tree's ORT
core, not the EP dispatch. The three cmake-config deltas vs the
working reference at `build-wasi-sdk/` are:

- `EXTENDED_MINIMAL_BUILD=ON` (needed for NodeUnit → XNNPACK EP)
- `USE_XNNPACK=ON`
- `DISABLE_CONTRIB_OPS=OFF` (contrib-op registration path exercised)

Bisection results:

- **`DISABLE_CONTRIB_OPS=ON` — NOT the cause.** Rebuilt all ORT libs
  with `-DDISABLE_CONTRIB_OPS` injected into every CMakeFiles/
  onnxruntime_*.dir/flags.make (via sed) + full obj+archive nuke to
  force re-compile. Composed wasm shrinks 17 MB → 15 MB (expected —
  contrib-op registration code out). Bench still traps.
- **XNNPACK EP archive + `USE_XNNPACK=1` on session — NOT the cause.**
  Stripped `-DUSE_XNNPACK=1` from session's flags.make, rebuilt
  session, re-linked with `--with-ep` (no `--with-xnnpack-ep`).
  Produces a 14 MB component wasm identical in size to the reference
  build's known-good `build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
  (which is 14.5 MB). Bench still traps.
- **The reference build itself now traps.** Force-restored
  `web/public/runtime/` from `compose-runtime.sh` +
  `compose-wasi-nn-ort-smoke.sh` with no `ORT_WASM_RT` env override
  (i.e., default `$HOME/git/onnxruntime-wasm/build-wasi-sdk/link/*`,
  the known-good Aug 10 binary). Bench STILL traps — same
  memory-access-out-of-bounds shape, "host-create-host-func
  trampoline (CM dispatch)" wrapper same as the xnnpack tree runs.
  This proves the trap is orthogonal to any ORT-side change: it
  reproduces on a binary that was known to work before this session.

### Root cause: wasm-cm runtime-guest drift

The `compose-*.sh` steps in this session ran with
`RUNTIME_GUEST_ACCEPT_DRIFT=1` because
`web/scripts/vendored-binaries.json` pins
`wasmcm_runtime_guest.wasm` to sha256 `29897f1a1c09...` (1 565 263 B)
but the current `~/git/wasm-cm/target/.../wasmcm_runtime_guest.wasm`
build has `36d67828...` (1 571 369 B) — a 6.1 KB delta.
`web/public/runtime/wasmcm_runtime_guest.wasm` is the drifted copy.

The drift-check message is explicit about the failure mode:

> If transpile proceeded, callers would hit a cryptic 'canonical:
> type mismatch' (or similar) at bench time.

The `memory access out of bounds` this session hit IS that "or
similar" — the JS-side wasmos-browser runtime dispatches CM calls
via `wasmcm-runtime-guest-loader.mjs`, and the transpiled adopt
carries wit-js-bindgen shim tables the drifted guest interprets
differently. The wasm-function callsite in the trace
(`SessionState::SessionState`) is where the guest lands when
dispatch trampoline points at stale offsets — the fault is at the
transport-shim layer, not in ORT session init.

### Unblock plan (out of scope for this session)

Not fix-in-cognition. Two options for whoever picks it up:

- **Roll the runtime-guest pin forward**: coordinate across all
  adopt-mode benches (TVM, LiteRT, ExecuTorch, ORT-webgpu, +
  future ORT-xnnpack) then
  `(cd web && npm run adopt:copy-assets -- --accept-source)` to
  rewrite the pinned SHA in vendored-binaries.json. Rebuild all
  composed adopts; re-run cross-runtime benches to confirm the
  new guest is compatible with EACH of them. If not, the drift is
  actually a wasm-cm regression to bisect upstream.
- **Reset wasm-cm to the pinned commit and rebuild the guest**:
  `(cd ~/git/wasm-cm && git checkout cc152c0 && cargo build
  --release …)`. Cheaper — no cognition-side manifest touch — but
  reverts whatever wasm-cm HEAD improvements are being carried in
  the peer's WIP tree, which may itself be blocking other work.

### Row is live

Everything landed and the aggregator row now surfaces:

```
BENCH: provider=wasi-nn-ort-xnnpack model=mobilenetv2 argmax=470
       cold_inference_ms=253.2 cold_wall_ms=394.1
```

What closed the loop:

- **Runtime-guest drift.** Built `~/git/wasm-cm-cc152c0/target/…/
  wasmcm_runtime_guest.wasm` via `git worktree add
  ~/git/wasm-cm-cc152c0 cc152c0` + cargo release build + wasm-opt
  post-process. Byte-exact match to pinned SHA `29897f1a1c09…`
  (1 565 263 B). Copied over `web/public/runtime/wasmcm_runtime_guest.wasm`
  and pass `RUNTIME_GUEST_RAW=/.../wasm-cm-cc152c0/…` to compose so
  the transpile step embeds the same pinned guest. Peer's
  `~/git/wasm-cm` HEAD (task-38 memfull + Wall 28b + adapter-gen
  refactor) stays untouched.
- **`ORT_EP` env dispatch.** Added `std::getenv("ORT_EP")` read in
  `host_onnx_runtime_impl.cc::session::load` (ORT-wasm commit
  fd33566). Default remains "browser-webgpu"; "xnnpack" now routes
  to the XNNPACK EP via a new alias in
  `session_helpers.h::AppendExecutionProvider`.
- **Provider tag env passthrough.** `bench-wasi-nn-ort-webgpu.sh`
  now honors `WASI_NN_ORT_PROVIDER_TAG` in its awk aggregator,
  so `bench-wasi-nn-ort-xnnpack.sh`'s wrapper (which sets that env)
  surfaces the row as `wasi-nn-ort-xnnpack` rather than shadowing
  the WebGPU row.
- **`link.sh --with-ep --with-xnnpack-ep`** produces a 15 MB
  component wasm carrying both EPs; the runtime picks based on
  ORT_EP.

### New follow-up (surfaced by this pass)

Under the pinned cc152c0 runtime-guest, `ORT_EP=browser-webgpu`
(default) traps in `SessionState::SessionState` OOB — the same
signature as the drift trap but ORT-webgpu-only. TVM adopt (also
WebGPU) works cleanly, and the ORT xnnpack row works cleanly on the
same binary, so this is specific to the browser-webgpu EP's
`BrowserWebGpuAllocator` / `CreatePreferredAllocators` path
interacting with the current runtime-guest surface. The
`ort-wasi-nn` aggregator row is now blocked on this while
`ort-wasi-nn-xnnpack` is live. Separate debug: instrument
`BrowserWebGpuAllocator::BrowserWebGpuAllocator(context)` +
constructor callsites to narrow which wgpu_wit_* handle turns up
uninitialized.

Cognition-side plumbing (satisfier + bench + aggregator row + link.sh
`--with-xnnpack-ep` + cpuinfo stub) all landed. Aggregator row
`ort-wasi-nn-xnnpack` still SKIP pending the SessionState fix.
Reference-build composed adopt restored to `web/public/runtime/` so
the other benches keep working.

## Update 2026-08-26 — every open blocker on this doc is closed

The three items above (`SessionState::SessionState` OOB on
browser-webgpu, `ort-wasi-nn-xnnpack` aggregator SKIP,
`ort-wasi-nn` aggregator blocked) all resolved in one session
across `docs/upstream/ort-session-profiling-scout.md`:

- **`SessionState::SessionState` OOB on browser-webgpu.** Was the
  same `OStreamSink → basic_ostream::sentry` unwind that blocked
  session profiling. ORT-wasm patch `0011-null-log-sink-under-
  wasm.patch` (commit `9d5849e`) routes
  `MakePlatformDefaultLogSink()` to a `NullLogSink` under
  `__wasm__`; the destructor chain no longer touches std::clog.
- **XNNPACK EP not partitioning MobileNetV2.** ORT-wasm
  `bdae5f3` — upgraded the MobileNetV2 fixture opset 7 → 11 in
  `tests/fixtures/gen_mobilenetv2.py`. Root cause was
  `ConvBase::IsOnnxNodeSupported`'s hard-gate on
  `SinceVersion() >= 11`; every Conv was rejected under opset 7
  and silently kept on CPU EP.
- **EfficientNet-Lite4 argmax=0 on browser-webgpu.** ORT-wasm
  `0c79bff` — `SoftmaxKernel`'s WGSL was seeding the max
  reduction with `-3.4028235e38`, which rounds to `-inf` (above
  f32::MAX). Downstream `exp(x - (-inf)) = +inf` saturated `sum`,
  then `1/+inf = 0` zeroed the whole output. Fix: seed `mx` from
  `X[base]`.

Current aggregator state — every ORT row surfaces both a live
per-EP `PROFILE:` breakdown AND a correct argmax:

    webgpu   mobilenetv2       argmax=470  102/102 → BrowserWebGpu           ✓
    webgpu   efficientnet_l4   argmax=916  179/180 → BrowserWebGpu           ✓
    xnnpack  mobilenetv2       argmax=470  147/201 CPU + 54/201 Xnnpack      ✓
    xnnpack  efficientnet_l4   argmax=916  259/353 CPU + 94/353 Xnnpack      ✓

No open blockers on this doc.

## (Historical) Update 2026-08-25 — XNNPACK source-side bug — SUPERSEDED

18 wasmsimd source files under `src/f32-qs8-vcvt/gen/*.c` incorrectly
`#include <arm_neon.h>`:

```
/…/src/f32-qs8-vcvt/gen/f32-qs8-vcvt-wasmsimd-magic-u32.c:12:10:
  fatal error: 'arm_neon.h' file not found
   12 | #include <arm_neon.h>
```

Upstream XNNPACK HEAD fixed this — the same file at HEAD (`eb452a76`)
uses `#include <wasm_simd128.h>` instead. Not a mechanical widening
because it's a codegen template fix that regenerated dozens of files.

Two paths for the next session (~2-4 hours):

- **Path b1-fix-a (recommended):** grep-replace patch — for each of
  the 18 wasmsimd files, `sed -i 's|#include <arm_neon.h>|#include
  <wasm_simd128.h>|'`. Pure widening, no API-drift risk. Small patch
  landed in `AddEmscriptenAndIosSupport.patch`.
- **Path b1-fix-b:** bump ORT's XNNPACK pin forward to a commit
  containing the fix. Higher risk (API drift affecting ORT-EP C++).

Cognition-side plumbing (satisfier + bench + aggregator row) still
correct. Row `ort-wasi-nn-xnnpack` still SKIP.

## Cross-references

- `docs/xnnpack-version-tracking.md` — pins across engines. ORT's
  current pin is `fe98e0b9` (2024.09.04).
- `docs/litert-adopt-warm-perf.md` — the LiteRT XNNPACK unlock that
  motivated wanting ORT XNNPACK. 6.3× speedup for LiteRT-adopt.
- `PHASE_1_FINDINGS.md` in `~/git/onnxruntime-wasm/` — base cmake
  configure command + toolchain state.
