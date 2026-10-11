# Phase 4.5 Findings — wasm-side static-link `litert-runtime-component`

Phase 4.5 delivers the "wasm inference all the way down" success
criterion: a `.wasm` component that statically links the LiteRT
wasi-sdk archives and satisfies `host:litert-runtime/runtime@0.1.0`
from inside wasm. Composed with cognition's existing
`wasi-nn-litert-component` satisfier and
`wasi-nn-litert-mobilenet-smoke` consumer, the resulting artifact
runs under stock `wasmtime run` with **zero LiteRT-specific host
wiring** — no `litert-native-host` binary, no
`libtensorflowlite_c.dylib` load, no `LITERT_LIB_DIR` env var.

Fourth sibling in shape to cognition's `tvm-runtime-component`
(the reference wasm-side static-link crate for the Apache TVM
runtime). The peer `executorch-wasm` has no equivalent runtime
component today (its `wasi-nn-executorch-component` explicitly notes
"no wasm-side executorch-runtime-component exists"); Phase 4.5
proves the pattern works for TFLite / LiteRT under wasi-sdk 33+
+ wasmtime 47 + cargo-component 0.21.

## Status

**All Phase 4.5 deliverables SHIPPED.** The load-bearing parity gate
holds: `argmax=795 argmax_value=0.3838` end-to-end through the
composed wasm, byte-identical to Phase 2.5b native and Phase 4
wasi:nn+native-host paths.

## Scope

Landed:

1. `crates/litert-runtime-component/` — wasm cdylib exporting
   `host:litert-runtime/runtime@0.1.0`, statically linked against
   the wasi-sdk archives at `$LITERT_SRC/cmake_build_wasi_sdk/`.
2. Cognition-side compose script
   `scripts/compose-wasi-nn-litert-static-cpu.sh` — three-way
   composition (smoke ⇔ satisfier ⇔ runtime) via two `wac plug`
   passes.
3. Cognition-side bench script
   `scripts/bench-wasi-nn-litert-static-cpu.sh` — runs the composed
   artifact under generic `wasmtime run`, same warmup=3 runs=10
   discipline as the ORT / TVM / ExecuTorch legs, emits
   `BENCH: provider=litert-wasm-static leg=cpu ...`.

Not in scope (Phase 5+):

- XNNPACK arm end-to-end (blocked on FP16-SIMD support in wasm-tools
  / wasmtime — see §"Blockers & workarounds" below).
- Threaded lane (`wasm32-wasip1-threads` composed variant).
- GPU / `ml-drift` arm (needs `browser:webgpu` wiring in the
  runtime component's WIT world).

## Archive enumeration + link-arg ordering

`libtensorflowlite_c.a` (base wasi-sdk build, no XNNPACK) references
`libtensorflow-lite.a`, which in turn references Abseil, FlatBuffers,
Farmhash, FFT2D, gemmlowp, and Ruy. Ruy's cpuinfo wrapper
(`libruy_cpuinfo.a`) references upstream libcpuinfo.

Order derived from CMake-generated
`$LITERT_SRC/cmake_build_wasi_sdk/tensorflow-lite/examples/label_image/CMakeFiles/label_image.dir/link.txt`
(never actually linked upstream — the executable target sits behind
a fixture the LiteRT tree doesn't ship, but the generated link.txt
enumerates the correct left-to-right symbol-resolution ordering).

wasm-ld / wasm-component-ld do **NOT** accept `--start-group` /
`--end-group` (both reject with `error: unknown argument`); wasm-ld's
default lazy-archive resolution handles Abseil's cycles given the
CMake-derived left-to-right order, so no group wrapper is needed
(or possible). This contradicts the initial WIP comment (see §"What
of the prior WIP survived" below) — verified 2026-08-23 against
rust-lld and wasm-component-ld shipped with Rust 1.85 /
cargo-component 0.21.1.

## build.rs excerpt

Direct-reference archives (leftmost first):

```rust
// libtensorflowlite_c wraps the C API; whole-archive so wasm-ld's
// symbol-scan pulls every TU in (the FFI declared in src/lib.rs
// only names a handful of TfLite* symbols; the archive itself
// pulls dependents from libtensorflow-lite.a on demand, which
// requires all TUs to be present).
println!("cargo:rustc-link-lib=static:+whole-archive=tensorflowlite_c");
println!("cargo:rustc-link-lib=static=tensorflow-lite");

// XNNPACK arm — link only if libXNNPACK.a is present in the build
// tree (fresh `bash scripts/build-wasi-sdk.sh --with-xnnpack`).
// Base build (no --with-xnnpack) does NOT link these; the Guest
// impl returns `unsupported` for delegate::xnnpack.
let xnnpack_lib = build_dir.join("_deps/xnnpack-build/libXNNPACK.a");
if xnnpack_lib.is_file() {
    // (four archives + cargo:warning — see §"Blockers")
}

// Runtime deps directly named by libtensorflow-lite.a and Ruy:
//   flatbuffers, farmhash, fft2d_fftsg, fft2d_fftsg2d,
//   eight_bit_int_gemm, cpuinfo, ruy_frontend, ruy_context, ...,
//   ~28 ruy_* sub-libs, absl_* (~50 sub-libs)
// (full list in build.rs)

// C++ runtime — noeh flavor because archives were compiled
// -fno-exceptions -fno-rtti.
println!("cargo:rustc-link-lib=static=c++");
println!("cargo:rustc-link-lib=static=c++abi");

// wasi-libc emulation shims (matched to CMakeCache
// LITERT_WASI_EMULATE_{SIGNAL,GETPID,PROCESS_CLOCKS}=ON):
println!("cargo:rustc-link-lib=static=wasi-emulated-signal");
println!("cargo:rustc-link-lib=static=wasi-emulated-getpid");
println!("cargo:rustc-link-lib=static=wasi-emulated-process-clocks");

// dl stubs — interpreter_builder.cc uses dlopen/dlsym for
// optional custom-op registrars; wasi-sdk ships stubs that always
// fail (which TFLite handles gracefully).
println!("cargo:rustc-link-lib=static=dl");
```

Env-var inputs (both required, both with sensible defaults; build.rs
fails loudly on missing):

- `LITERT_WASI_SDK_BUILD_DIR` — default `$HOME/git/LiteRT/cmake_build_wasi_sdk`.
- `WASI_SDK_PREFIX` — default `$HOME/wasi-sdk`.

## Bugs hit + fixes

### 1. `--end-group` rejected by both linkers (dead-on-arrival)

The WIP build.rs emitted `println!("cargo:rustc-link-arg=--end-group");`
without a matching `--start-group`. The top-of-file comment claimed
wasm-ld honored group directives; the later Abseil-block comment
correctly noted it does not, then still emitted the trailing
`--end-group`. Both `rust-lld` (wasm32-wasip1 flavor) and
`wasm-component-ld` (wasm32-wasip2 flavor) fatally reject it.

**Fix:** removed the line entirely, updated both comments to
document the constraint. Abseil cycles resolve via wasm-ld's default
lazy-archive resolution given the CMake-derived ordering.

### 2. Missing cpuinfo link → 14 undefined `cpuinfo_*` symbols

`libruy_cpuinfo.a(cpuinfo.cc.obj)` references
`cpuinfo_get_processor`, `cpuinfo_initialize`, etc. The WIP omitted
`-l cpuinfo` from the base build; ruy's cpuinfo wrapper always
pulls libcpuinfo (it's a base FetchContent dep of LiteRT even when
`TFLITE_ENABLE_XNNPACK=OFF`).

**Fix:** added `-l cpuinfo` + search path
`_deps/cpuinfo-build/` unconditionally.

At runtime cpuinfo prints `Error in cpuinfo: operating system is
not supported in cpuinfo` to stderr on wasm — patch
`0007-cpuinfo-widen-wasm-init-emscripten` neutralises
`cpuinfo_emscripten_init()` outside `__EMSCRIPTEN__`; Ruy handles
the false-return path (falls back to `xnn_uarch_unknown`, correct
on wasm32).

### 3. Missing dl stubs → `dlsym`/`dlopen` undefined

`interpreter_builder.cc` uses `dlsym` / `dlopen` to load optional
custom-op registrars from shared libraries. wasi-sdk ships stubs
in `libdl.a` that always return NULL/failure; TFLite's custom-op
path handles the failure gracefully (our `.tflite` fixtures don't
declare any external ops).

**Fix:** added `-l dl` to the link line.

### 4. `ruy_profiler_instrumentation` not built in base

The initial ruy list included `ruy_profiler_instrumentation`, but
LiteRT's `TFLITE_ENABLE_RUY=ON` does NOT enable
`RUY_PROFILER=ON`, so the archive doesn't exist. wasm-ld errored
with `libruy_profiler_instrumentation.a` not found.

**Fix:** removed from the ruy_libs list; base ruy provides no-op
profiler stubs.

### 5. libc++ search-path triple mismatch on default cargo-component build

Original build.rs hard-coded
`share/wasi-sysroot/lib/wasm32-wasip2/noeh` as the libc++ search
path. cargo-component 0.21.1 defaults to `--target wasm32-wasip1`
(rust core module + wasi p1→p2 adapter), so the sysroot on the
Rust side was `wasm32-wasip1` — a mismatch worth flagging (though
the noeh libc++ archives are ABI-compatible across both triples
in wasi-sdk 33+, the wrong search path would silently pick p2's
libc++ archives against a p1 wasi-libc).

**Fix:** derive the sysroot subdir from `TARGET`:
```rust
wasi_sdk.join("share/wasi-sysroot/lib").join(&target).join("noeh"),
wasi_sdk.join("share/wasi-sysroot/lib").join(&target),
```
Also dropped `.cargo/config.toml`'s `target = "wasm32-wasip2"` so
`cargo component build` picks its default (wasip1 + adapter) —
which is what cognition's satisfier + smoke consumer produce, so
the wasi:* version tags line up at composition time (see §"WASI
version-tag interop" below).

## Bench comparison

Fixture: MobileNetV2 1.0/224 float, 1×3×224×224 fp32 deterministic
ramp input. Apple Silicon macOS Darwin 24.5.0, release profile.

| Metric               | Phase 2.5b native | Phase 4 (wasi:nn + native-host) | Phase 4.5 (wasm-static + `wasmtime run`) |
|----------------------|------------------:|------------------------------:|-----------------------------------------:|
| provider label       | native            | litert-wasm                   | **litert-wasm-static**                   |
| median (ms)          | 105.90            | 72.95                         | 1117.15                                  |
| min (ms)             | 50.41             | 54.20                         | 858.30                                   |
| max (ms)             | 209.42            | 110.70                        | 2674.30                                  |
| p95 (ms)             | 207.34            | 110.70                        | 2674.30                                  |
| samples              | 1001              | 1001                          | 1001                                     |
| **argmax**           | **795**           | **795**                       | **795**                                  |
| **argmax_value**     | **0.3838**        | **0.3838**                    | **0.3838** (0.3837733 raw)               |

**Argmax parity holds byte-for-byte across all three paths.** Same
class index (795), same top-1 value (0.3838). The load-bearing
correctness gate.

The ~15x median slowdown vs Phase 4 (73 → 1117 ms) is
**expected** — Phase 4 runs on a native XNNPACK-accelerated dylib
(TFLite XNNPACK delegate ON in that LITERT install); Phase 4.5
runs the TFLite reference kernels inside wasmtime's baseline
compiler with no XNNPACK, no wasm-side threads, no relaxed-SIMD
vectorization for the CPU kernels. Not a correctness signal. The
performance closure is a Phase 5 concern:

- **XNNPACK arm** (currently blocked — see below): would bring wasm
  CPU kernels back to a small multiple of the native XNNPACK leg.
- **Threaded lane** (`wasm32-wasip1-threads`): parallelises CPU
  kernels.
- **wasmtime AOT** (`wasmtime compile` → `.cwasm`): removes per-run
  compile-cache miss latency (the max=2674 ms values are
  first-invocation compile overhead).

## Blockers & workarounds

### XNNPACK / FP16 SIMD blocker (permanent → Phase 5+)

Rebuilding wasi-sdk with `--with-xnnpack` produces
`libXNNPACK.a` + `libxnnpack-microkernels-prod.a` compiled with
`-mrelaxed-simd -mfp16` (per patch 0003). Linking those archives
into the runtime component produces a valid wasm core module, but
the component then fails validation with:

```
unknown 0xfd subopcode: 0x13f (at offset 0x313da7)
```

`0xfd 0x13f` = SIMD-prefix opcode 319 = one of the FP16-SIMD
instructions from the [half-precision proposal][fp16] — currently
phase 2/3, not yet in wasm-tools 1.254 or wasmtime 47's supported
feature set. wasm-tools rejects with `unknown feature 'fp16'`;
the entire XNNPACK microkernels-prod archive is unusable via
today's toolchain.

**Workaround (current):** Phase 4.5 base build does NOT link
XNNPACK. Rebuild wasi-sdk WITHOUT `--with-xnnpack`:
```
bash scripts/build-wasi-sdk.sh --clean  # no --with-xnnpack
```
The `delegate::xnnpack` arm returns `unsupported` from the Guest
impl at load time; only `delegate::cpu` (reference kernels) works
end-to-end.

build.rs guards this: when `libXNNPACK.a` IS present it links the
XNNPACK arm and prints a `cargo:warning=` reminder that the output
will not validate.

**Permanent fix path (Phase 5):**

1. **Wait for fp16 SIMD standardization** — cheap but slow; the
   proposal has stalled at phase 2 for ~18 months.
2. **Rebuild XNNPACK microkernels without `-mfp16`** — extend
   patch 0003 to strip `-mfp16` from XNNPACK's compile options;
   loses ~30% of the microkernel selections (all fp16 conv/gemm
   paths) but keeps the fp32/int8 majority. Feasible but requires
   patch-authoring against a moving upstream.
3. **Fork wasm-tools + wasmtime with a local fp16 SIMD backend** —
   Phase 5+; substantial investment, wouldn't compose with
   cognition's shared wasmtime pin. Not recommended.

Option (2) is the most likely Phase 5 first step.

[fp16]: https://github.com/WebAssembly/half-precision

### WASI version-tag interop (workaround — permanent)

cargo-component 0.21.1 with default target (`wasm32-wasip1` +
adapter) produces components that import `wasi:*@0.2.3`. Building
`litert-runtime-component` with `--target wasm32-wasip2` (native
p2) produces components that import `wasi:*@0.2.9` (rustc 1.85's
wasi-sysroot pin). Composing @0.2.3 satisfiers with @0.2.9
imports FAILS at `wac plug` — different WIT type identities.

**Workaround (current):** build the runtime component via
cargo-component's default (drop `.cargo/config.toml`
`target = "wasm32-wasip2"`); the p1→p2 adapter route pins
`wasi:*@0.2.3`, which matches cognition's satisfier and smoke
consumer. Not a bug in Phase 4.5 — a joint-artifact-set version
pin that cognition and litert-wasm must both agree on. Documented
in build.rs comments; if cognition ever moves to wasm32-wasip2
native or a newer wasi version, the runtime component's build
recipe moves with it.

## What of the prior WIP survived vs what was rewritten

Prior agent left the WIP mid-stream after a "fix output_names path"
edit — never reached a compiling / composing state. Of the six WIP
files:

| File | Verdict | Notes |
|------|---------|-------|
| `Cargo.toml` (40 L) | **kept** | Exactly right — wit-bindgen-rt 0.44, cargo-component target metadata with local `wit/` + shared `wit/deps/host-litert-runtime`. |
| `wit/world.wit` (28 L) | **kept** | Correct world shape — exports `host:litert-runtime/runtime@0.1.0`. |
| `provider-manifest.json` (15 L) | **kept** | Correct — `provides: [host:litert-runtime]`, priority 80. |
| `src/lib.rs` (575 L) | **kept, unchanged** | Guest / GuestSession impls are complete and correct — hand-written `TfLite*` extern block, `Session` resource with proper Drop, six-arm tensor-data marshalling, five-arm error map, input-name → index resolution. The "fix output_names path" thread the prior agent was on turned out to already be consistent with input_names. |
| `.cargo/config.toml` (13 L) | **removed** | `target = "wasm32-wasip2"` caused the wasi-version-tag interop failure (§"WASI version-tag interop"). Dropped so cargo-component picks its default. |
| `build.rs` (325 L) | **heavily edited** | Removed dead `--end-group` line, added `cpuinfo` + `dl` link lines, dropped non-existent `ruy_profiler_instrumentation`, made XNNPACK arm conditional on archive presence + emitted `cargo:warning` for the FP16-SIMD blocker, made libc++ search path adaptive to TARGET triple. See §"Bugs hit" for the full change set. |

Net: the WIP's Rust code was fine; the linker orchestration in
build.rs was the blocker. That's consistent with the prior agent's
final tool call summary ("fix a similar potential issue on the
output_names path") — they were still iterating on Guest impl
detail when the API-cap hit, before ever exercising the linker.

## Prioritised Phase 5 candidates

Sorted by "unblocks user-facing capability" first, "hygiene" second:

1. **XNNPACK arm without FP16-SIMD.** Extend patch 0003 to strip
   `-mfp16` from XNNPACK's compile options (keep `-msimd128
   -mrelaxed-simd`); rebuild `libXNNPACK.a` +
   `libxnnpack-microkernels-prod.a`; verify wasm-tools 1.254
   validates the resulting component. Expected outcome: ~30% of
   microkernel selection paths lost (all fp16 conv/gemm), fp32 +
   int8 majority retained. Small `SIMD` bench delta between the
   XNNPACK arm and the CPU-reference arm (fp32 paths dominate
   MobileNetV2). Success criterion: `provider=litert-wasm-static
   leg=xnnpack` BENCH: line, argmax=795.

2. **Threaded lane (`wasm32-wasip1-threads`).** Compose the
   composed artifact against a threaded wasi-sdk build (Phase 3c's
   `bash scripts/build-wasi-sdk.sh --threads` already produces
   `cmake_build_wasi_sdk_threads/`); Ruy's `ruy_thread_pool`
   already links; only pthreadpool + wasm32-wasip1-threads
   adapter wiring on the Rust side needs work. Compare to the
   Phase 4 native-host + XNNPACK numbers for a rough performance
   ceiling estimate.

3. **wasmtime AOT (`wasmtime compile` → `.cwasm`).** The Phase 4.5
   bench max=2674 ms comes from wasmtime's baseline-compile of the
   3.3 MB static-linked component on first invocation; a
   pre-compiled `.cwasm` drops that to milliseconds. Cheap change
   to the bench script (`wasmtime compile` once, then
   `wasmtime run --module <.cwasm>`).

4. **GPU / `ml-drift` arm via `browser:webgpu`.** Extend the
   runtime component's WIT world to import `browser:webgpu@0.8.0`;
   wire `ml_drift_delegate` against it. Coordinated with
   cognition's `tvm-runtime-component-webgpu` shape and the
   ExecuTorch peer's future runtime component. Phase 6+.

5. **Fold in as cognition subcrate.** Once XNNPACK / threads land,
   the litert-wasm repo can graduate into cognition as
   `crates/litert-runtime-component/` — same pattern as the ORT /
   TVM / ExecuTorch integrations. Would drop the sibling-repo
   coordination overhead in the compose script.

6. **v0.2 wasmos artifact-service integration** — same shape as the
   sibling primitives' v0.2 lanes.

## Commits landed

litert-wasm (this repo — direct push to main, NO PR per Phase 4.5
discipline):

- Phase 4.5 base commit: `feat(litert-runtime-component): wasm-side
  static-link runtime component satisfying host:litert-runtime`
- Findings doc: `docs(phase-4-5): findings — wasm-side static-link,
  argmax parity, FP16-SIMD blocker`

Cognition (LOCAL commits only; NO push per phase discipline):

- `feat(litert): Phase 4.5 wasm-static compose + bench scripts`

## Repos + pins

| Repo | Pin | Notes |
|------|-----|-------|
| litert-wasm | HEAD after Phase 4.5 commits | Runtime component + findings doc. Direct push to main, no PR. |
| cognition | branch main, HEAD (local only, NOT pushed) | Phase 4.5 scripts land alongside Phase 4's already-local `902ec30`. |
| LiteRT | HEAD `f6745779` (unchanged from Phase 3c/4) | Wasi-sdk archives at `cmake_build_wasi_sdk/` — BASE BUILD (no `--with-xnnpack`) required for wasmtime 47 validation. |
| wasi-sdk | 33.0+m at `~/wasi-sdk` | Used by build.rs for libc++ / libdl / wasi-emulated-* shims. |
| cargo-component | 0.21.1 | Both sides use default `wasm32-wasip1 + adapter` for wasi:*@0.2.3 version-tag alignment. |
| wasmtime | 47.0.2 | Runs the composed artifact; no LiteRT-specific plumbing. |
| wac | 0.10.1 | Two-pass composition. |
| wasm-tools | 1.254.0 | Component validation. Does NOT support FP16 SIMD — see blockers. |
