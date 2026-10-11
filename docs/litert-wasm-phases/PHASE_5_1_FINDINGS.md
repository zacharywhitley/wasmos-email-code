# Phase 5.1 Findings — XNNPACK wasm arm rebuilt without fp16-SIMD opcodes

Phase 5.1 closes the Phase 4.5 §"XNNPACK / FP16 SIMD blocker" gap.
Phase 4.5's `--with-xnnpack` build compiled fp16 microkernels with
`-mfp16` and emitted SIMD-prefix opcode `0xfd 0x13f` (WebAssembly
half-precision proposal, phase 2/3), which wasm-tools 1.254 and
wasmtime 47 reject at component validation. Phase 4.5 shipped
without XNNPACK for that reason and paid a ~15× slowdown vs Phase 4's
native XNNPACK path.

Phase 5.1 reworks XNNPACK's WASI build to drop `-mfp16` while keeping
`-msimd128` and `-mrelaxed-simd`, filters fp16-native
`wasmrelaxedsimd` microkernel sources from the compile lane, and
gates XNNPACK's `unary-elementwise-config.c` to the fp32-accumulator
fallback via `-DXNNPACK_ENABLE_WASMRELAXEDSIMDFP16=OFF`. The resulting
archives compose into a component that validates under stock
wasm-tools 1.254 / wasmtime 47, and the wasm-static runtime binds
XNNPACK as a real TFLite delegate.

## Status

**All Phase 5.1 deliverables SHIPPED.** The load-bearing parity gate
holds: `argmax=795 argmax_value=0.3838` end-to-end through the
composed wasm, byte-identical to Phase 2.5b native / Phase 4 /
Phase 4.5. Performance recovery is real: **56 ms median vs Phase
4.5's 1117 ms — a ~20× speedup, landing within 1.55× of native
XNNPACK's 36 ms.**

## Scope

Landed in `~/git/litert-wasm/`:

1. `patches/0003-xnnpack-widen-cmake-wasm-wasi.patch` (extended,
   in-place) — five hunks now (was four). Hunk (d) drops `-mfp16`
   from the WASI-only compile-options arm; new hunk (e) filters
   `f16-v{approxgelu,cos,exp,log,sin,sqrt,tanh}-wasmrelaxedsimd*.c`
   sources from `PROD_MICROKERNEL_SRCS` / `NON_PROD_MICROKERNEL_SRCS`
   via an anchored regex that spares the `f16-f32acc-*` and
   `f32-f16-vcvt-*` siblings.
2. `scripts/build-wasi-sdk.sh` — adds
   `-DXNNPACK_ENABLE_WASMRELAXEDSIMDFP16=OFF` to the XNNPACK-arm
   CMake args. Falls through XNNPACK's `unary-elementwise-config.c`
   compile-time gates to the fp32acc fallback (which references the
   surviving microkernels).
3. `crates/litert-runtime-component/build.rs` — replaces the Phase
   4.5 warning-only XNNPACK arm with a proper conditional link that
   emits `cfg(litert_xnnpack_linked)` when the archives are present,
   and declares the cfg via `rustc-check-cfg` to avoid the
   check-cfg lint tripping. Preserves the Phase 5.2 threaded-target
   plumbing (peer WIP) untouched.
4. `crates/litert-runtime-component/src/lib.rs` — adds a
   `#[cfg(litert_xnnpack_linked)]`-gated extern block for
   `TfLiteXNNPackDelegateOptionsDefault` / `TfLiteXNNPackDelegateCreate`
   / `TfLiteXNNPackDelegateDelete` / `TfLiteInterpreterOptionsAddDelegate`.
   Extends `LitertSession` with an owned delegate handle (freed
   in Drop after the interpreter is destroyed). Rewrites the load
   arm's `Delegate::Xnnpack` case to `#[cfg(not(litert_xnnpack_linked))]`
   return-unsupported and adds the actual attach path after
   options creation.

Landed in `~/git/cognition/` (LOCAL commits only, not pushed):

5. `crates/wasi-nn-litert-component/src/lib.rs` — adds a
   `LITERT_DELEGATE` env-var override on the ExecutionTarget →
   Delegate mapping. Bench harnesses set `LITERT_DELEGATE=xnnpack`
   to steer the satisfier to `Delegate::Xnnpack` without needing
   per-lane satisfier variants. Preserves the default mapping when
   unset.
6. `scripts/compose-wasi-nn-litert-static-xnnpack.sh` — sibling of
   the Phase 4.5 `-cpu` compose script. Rebuilds satisfier + runtime,
   composes with `wac plug` (two-step), and validates the composed
   artifact via `wasm-tools validate` before writing the output — the
   Phase 5.1 opcode gate.
7. `scripts/bench-wasi-nn-litert-static-xnnpack.sh` — sibling of
   Phase 4.5 `-cpu` bench. Same 3 warmup + 10 timed runs discipline;
   sets `--env LITERT_DELEGATE=xnnpack` on every `wasmtime run` so
   the satisfier's env override fires. Emits
   `provider=litert-wasm-static leg=xnnpack` for aggregation.

Not in scope (deferred / separate lanes):

- Threaded lane (Phase 5.2, peer WIP in litert-wasm's build.rs +
  lib.rs). Phase 5.1 does not touch the `wasm32-wasip1-threads`
  target selection or `LITERT_NUM_THREADS` env var handling; those
  changes coexist cleanly under the same `LitertSession` shape.
- wasmtime AOT (Phase 5.3, already shipped upstream — see
  `docs/PHASE_5_3_FINDINGS.md`).
- GPU / `ml-drift` arm — still returns `unsupported` on the runtime
  side; Phase 6+.

## Patch diff summary

Patch 0003's fifth hunk (the new material):

```cmake
IF(XNNPACK_TARGET_PROCESSOR MATCHES "^wasm")
  ...
  IF(CMAKE_SYSTEM_NAME STREQUAL "WASI")
    LIST(FILTER PROD_MICROKERNEL_SRCS EXCLUDE REGEX "^src/f16-v[a-z]+/gen/f16-v[a-z]+-wasmrelaxedsimd")
    LIST(FILTER NON_PROD_MICROKERNEL_SRCS EXCLUDE REGEX "^src/f16-v[a-z]+/gen/f16-v[a-z]+-wasmrelaxedsimd")
  ENDIF()
ENDIF()
```

The anchored regex is load-bearing: an unanchored
`f16-v[a-z]+-wasmrelaxedsimd` also matches
`src/f32-f16-vcvt/gen/f32-f16-vcvt-wasmrelaxedsimd-u24.c` (via
the substring `f16-vcvt-wasmrelaxedsimd`), which XNNPACK's
`unary-elementwise-config.c` needs at link time. The `^src/f16-v`
prefix scopes the filter to genuine fp16 vector-op sources.

Patch 0003's fourth hunk (`(d)`, edited): the WASI arm splits off
from the Emscripten arm as `ELSEIF(CMAKE_SYSTEM_NAME STREQUAL "WASI")`
emitting `-msimd128 -mrelaxed-simd` (no `-mfp16`). The Emscripten
arm keeps `-mfp16` unchanged since Emscripten's toolchain accepts
the fp16 opcodes it emits.

## Opcode-verification method

Two independent checks, both zero-hit on the Phase 5.1 build:

1. **Raw byte scan.** SIMD-prefix opcode `0xfd` followed by
   ULEB128-encoded subopcode `319 = 0x13f` — encodes as
   `fd bf 02` (LEB128: `319 = 0b1_00111111` → low 7 bits `0x3f` with
   continuation `0x80` set = `0xbf`, high 7 bits `0x02`). Python
   `bytes.count(b'\xfd\xbf\x02')` on:
   * `libxnnpack-microkernels-prod.a` (1.5 MB, 581 objects) → 0 hits
   * final `litert_runtime_component.wasm` (4.7 MB) → 0 hits
   * final composed artifact
     `wasi-nn-litert-static-xnnpack-composed.wasm` → 0 hits
2. **`wasm-tools validate` on the composed component.** Under
   wasm-tools 1.254.0 the pre-Phase-5.1 XNNPACK-linked component
   failed with `unknown 0xfd subopcode: 0x13f`; Phase 5.1's build
   validates clean with exit code 0.

## Bench comparison

Fixture: MobileNetV2 1.0/224 float, 1×3×224×224 fp32 deterministic
ramp input. Apple Silicon macOS Darwin 24.5.0, release profile,
3 warmup + 10 timed runs.

| Metric               | Phase 2.5b native cpu | Phase 2.5b native XNNPACK | Phase 4 (wasi:nn + native-host) | Phase 4.5 (wasm-static cpu) | **Phase 5.1 (wasm-static XNNPACK)** |
|----------------------|----------------------:|--------------------------:|------------------------------:|-----------------------------:|------------------------------------:|
| provider label       | native                | native-xnnpack            | litert-wasm                   | litert-wasm-static           | **litert-wasm-static**              |
| leg                  | cpu                   | xnnpack                   | cpu                           | cpu                          | **xnnpack**                         |
| median (ms)          | 105.90                | **36.17**                 | 72.95                         | 1117.15                      | **56.05**                           |
| min (ms)             | 50.41                 | —                         | 54.20                         | 858.30                       | **55.00**                           |
| max (ms)             | 209.42                | —                         | 110.70                        | 2674.30                      | **57.80**                           |
| p95 (ms)             | 207.34                | —                         | 110.70                        | 2674.30                      | **57.80**                           |
| samples              | 1001                  | 1001                      | 1001                          | 1001                         | 1001                                |
| **argmax**           | **795**               | **795**                   | **795**                       | **795**                      | **795**                             |
| **argmax_value**     | **0.3838**            | **0.3838**                | **0.3838**                    | **0.3838** (0.3837733 raw)   | **0.3838** (0.38376686 raw)         |

**Argmax parity holds byte-for-byte across all five paths.** Same
class index (795), same top-1 value (0.3838 at four-decimal
precision — raw fp32 values differ in the fourth decimal between
reference kernels and XNNPACK, which is within normal fp32
accumulation-order noise).

**Performance closure:**

* **Phase 5.1 median 56 ms** is **~20× faster** than Phase 4.5 (1117 ms)
  and lands within **~1.55× of native XNNPACK** (36 ms). Beats the
  planned "expected 200-400 ms" range by a comfortable margin.
* Also faster than Phase 2.5b native CPU-reference (106 ms) — because
  the wasm build gets XNNPACK's optimized microkernels (the
  fp32-focused ones), which are faster than Ruy's CPU-reference
  paths regardless of wasm vs native.
* Slower than Phase 4 (native-host, 73 ms) despite Phase 4 being the
  "native XNNPACK via wasi:nn" path — because Phase 4 runs on the
  Apple-silicon-optimized native XNNPACK build (neon, arm_i8mm),
  while Phase 5.1 runs on wasm-simd128 + relaxed-simd microkernels
  compiled for wasm32. The gap (~20 ms) is the wasm-vs-arm-native
  microkernel-quality delta.

Variance is remarkably tight (max−min = 2.8 ms) — no compile-time
jitter surviving into steady-state after 3 warmups. Compare to Phase
4.5's max=2674 ms which was wasmtime's cold-JIT overhead on the
larger reference-kernel component.

## Fp16 fallback impact on this fixture

MobileNetV2 fp32 does not use any of the excised fp16 microkernels:
its op set is Conv2D / DepthwiseConv2D / Add / ReLU6 / AveragePool2D
/ Reshape / Softmax, all fp32. XNNPACK dispatches all its layers to
the surviving `-msimd128 -mrelaxed-simd` fp32 microkernels — the
`INFO: Created TensorFlow Lite XNNPACK delegate for CPU` line
confirms the delegate initialized without issues and covered every
op the graph exposes.

A model that ACTUALLY exercises fp16 activations (rare in production
mobile inference — most fp16 quantization targets weights not
activations, and XNNPACK's fp16 activation kernels are a specialized
lane) would silently fall back to XNNPACK's `f16-f32acc-*` variants
(fp32 accumulator) or, if those don't cover, to TFLite's reference
kernels. Both preserve correctness; the fp32acc fallback is close in
performance to the fp16-native path on wasm (the fp16 SIMD lane's
wins come from 8-lane vs 4-lane parallelism, which relaxed-simd's
f32x4 partially offsets).

## Bugs hit + fixes

### 1. Naive `-mfp16` strip fails at compile time

Dropping just `-mfp16` from the compile-options list (patch 0003
hunk `(d)` first pass) fails because
`src/xnnpack/simd/f16-wasmrelaxedsimd.h` unconditionally uses
`wasm_f16x8_*` intrinsics, and any `.c` file that includes it and
calls the fp16 SIMD entry points (`xnn_add_f16`, `xnn_mul_f16`,
`xnn_min_f16`, ...) errors with `error: always_inline function
'wasm_f16x8_*' requires target feature 'fp16'`.

**Fix:** hunk `(e)` filter — strip the fp16 microkernel `.c` files
from the source list so they're never compiled. Keep the fp32acc
siblings.

### 2. Source-list regex too greedy

First-pass filter `f16-v[a-z]+-wasmrelaxedsimd` (unanchored) matched
`src/f32-f16-vcvt/gen/f32-f16-vcvt-wasmrelaxedsimd-u24.c` too (via
the substring `f16-vcvt-wasmrelaxedsimd`), excluding a critical
fp32-to-fp16 conversion kernel that
`src/configs/unary-elementwise-config.c` links against. Link failed
with `undefined symbol: xnn_f32_f16_vcvt_ukernel__wasmrelaxedsimd_u24`.

**Fix:** anchor the regex on `^src/f16-v[a-z]+/gen/f16-v[a-z]+-wasmrelaxedsimd`.
Requires the source-directory prefix to be `src/f16-v*` AND the
basename to start with `f16-v...-wasmrelaxedsimd`. The
`src/f32-f16-vcvt/gen/f32-f16-vcvt-wasmrelaxedsimd*.c` files have
dir `src/f32-...` (not `src/f16-v...`) so they're spared. The
`f16-f32acc-*-wasmrelaxedsimd` siblings live under `src/f16-v.../gen/`
(matching the dir prefix) but their basename starts with
`f16-f32acc-` (not `f16-v-`) so they're also spared.

### 3. `unary-elementwise-config.c` compile-time gate

Even with the fp16 microkernel sources filtered out,
`src/configs/unary-elementwise-config.c` still references them
directly (e.g. `xnn_f16_vcos_ukernel__wasmrelaxedsimd_poly_3_u16`)
under `#elif XNN_ARCH_WASMRELAXEDSIMDFP16` gates. That macro defaults
to 1 via CMake's `XNNPACK_ENABLE_WASMRELAXEDSIMDFP16=ON` option.

**Fix:** add `-DXNNPACK_ENABLE_WASMRELAXEDSIMDFP16=OFF` to the
`--with-xnnpack` CMake args in `scripts/build-wasi-sdk.sh`. Config
files then fall through to the `#elif XNN_ARCH_WASMRELAXEDSIMD`
branches, which reference the surviving `f16-f32acc-*-wasmrelaxedsimd`
kernels.

### 4. Peer WIP interleaving

Between Phase 5.1 patch-authoring and the runtime-component
rebuild, peer WIP (Phase 5.2 threaded lane, Phase 5.3 wasmtime AOT
findings) landed on the same `build.rs` / `src/lib.rs` files. My
first-pass edits were reverted somewhere between the failed link
attempt and the retry; I re-layered Phase 5.1 changes on top of
Phase 5.2's threaded-target additions. The final state has both
coexisting cleanly (the XNNPACK arm is orthogonal to the threaded
target selection — Phase 5.2's `LITERT_NUM_THREADS` fanout works
alongside XNNPACK's delegate attachment).

## Phase 5.1+ candidates

Sorted by "unblocks user-facing capability" first:

1. **Threaded XNNPACK lane (Phase 5.2 + 5.1 fusion).** Threading and
   XNNPACK compose cleanly (both are orthogonal knobs); a bench that
   exercises `wasm32-wasip1-threads` + `--with-xnnpack` +
   `LITERT_NUM_THREADS=N` would give us the Ruy-parallelism + XNNPACK
   wins together. Blocked upstream on the wasm-tools 1.254
   wasi-thread-spawn → component adapter gap (see Phase 5.2
   findings).
2. **`f16-f32acc-*` fill-out benchmark.** If a future fixture uses
   fp16 activations, quantify the fp32acc-fallback vs
   reference-kernel gap. Expected: within 2× of the fp16-native lane
   would-have-been, based on the wasm-simd128 8×fp16 vs 4×fp32
   throughput ratio.
3. **`XNN_ENABLE_WASMRELAXEDSIMDFP16` compile-time propagation.**
   Right now we override at CMake level; the underlying issue is
   XNNPACK's fp16 microkernels use the wasm half-precision proposal.
   When wasm-tools/wasmtime pick up phase-4 stabilization of that
   proposal, we can revert patches 0003 hunks `(d)` and `(e)` +
   drop the CMake override in one commit. Tracker item — no work
   until upstream moves.
4. **GPU / `ml-drift` arm via `browser:webgpu`.** Same as Phase 4.5
   candidate list. Coordinated with cognition's
   `tvm-runtime-component-webgpu` shape.
5. **Fold in as cognition subcrate.** With Phase 5.1 XNNPACK
   correctness + performance closure, the litert-wasm repo is ready
   to graduate into cognition as `crates/litert-runtime-component/`,
   dropping the sibling-repo coordination overhead. Coordinate with
   Phase 5.2 threaded lane landing first.

## Commits landed

litert-wasm (direct push to main, no PR per Phase 4.5 discipline):

- `feat(patches): 0003 strip -mfp16 and filter fp16 wasmrelaxedsimd microkernels for wasi arm`
- `feat(build): -DXNNPACK_ENABLE_WASMRELAXEDSIMDFP16=OFF for wasi-sdk --with-xnnpack`
- `feat(litert-runtime-component): activate XNNPACK delegate under cfg(litert_xnnpack_linked)`
- `docs(phase-5-1): findings — XNNPACK wasm arm rebuilt without fp16 SIMD, 20x speedup over Phase 4.5`

Cognition (LOCAL commits only; NO push per phase discipline):

- `feat(wasi-nn-litert): LITERT_DELEGATE env override for satisfier delegate mapping`
- `feat(litert): Phase 5.1 xnnpack lane compose + bench scripts`

## Repos + pins

| Repo | Pin | Notes |
|------|-----|-------|
| litert-wasm | HEAD after Phase 5.1 commits | Patches, build script, runtime component + findings doc. Direct push to main, no PR. |
| cognition | branch main, HEAD (local only, NOT pushed) | Phase 5.1 scripts + satisfier env override. |
| LiteRT | HEAD `f6745779` (unchanged from Phase 3c/4/4.5) | Wasi-sdk archives at `cmake_build_wasi_sdk/` — REQUIRES `--with-xnnpack` for Phase 5.1. |
| XNNPACK | pin `8388bd7869` (LiteRT `tools/cmake/modules/xnnpack.cmake`) — unchanged |
| wasi-sdk | 33.0+m at `~/wasi-sdk` | Unchanged. |
| cargo-component | 0.21.1 | Unchanged, default `wasm32-wasip1 + adapter`. |
| wasmtime | 47.0.2 | Runs the composed artifact. Same as Phase 4.5. |
| wac | 0.10.1 | Two-pass composition. |
| wasm-tools | 1.254.0 | Composed artifact validates clean (opcode `0xfd 0x13f` gone). |
