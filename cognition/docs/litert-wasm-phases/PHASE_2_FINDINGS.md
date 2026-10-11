# Phase 2 Findings — LiteRT native binding + bench harness

Follow-up session to Phase 1's scaffold-landing. Scope was bounded:
prove the C++ runtime binding works on the host BEFORE tackling
wasm — validate the C-API surface, the delegate wiring, and a real
model in the fastest-to-iterate environment. Mirrors what the
ExecuTorch peer's `executorch-bench-native` established as its first
milestone.

## Status

- **Bindgen wrapper** landed against the classical TFLite C API
  (`tflite/c/c_api.h` + `tflite/c/c_api_types.h` +
  `tflite/c/common.h` + `tflite/delegates/xnnpack/xnnpack_delegate.h`).
  Ceremony lives in
  `crates/litert-runtime-native/build.rs`; downstream code imports
  `litert_runtime_native::ffi::*` and never touches the bindgen
  builder. Generated bindings clock in at ~1,796 lines. Surface
  allowlist is `TfLite*` + `TFLITE_*` — no upstream C++ types leak
  into Rust.
- **`litert-runtime-native` fill-in.** The `runtime::Host` +
  `runtime::HostSession` impls are wired for every arm of the Layer-1
  WIT: `load`, `signature-names`, `input-names`, `output-names`,
  `run`, `drop`. The `.tflite` bytes go through `TfLiteModelCreate` →
  `TfLiteInterpreterCreate` → per-input `TfLiteTensorCopyFromBuffer` →
  `TfLiteInterpreterInvoke` → per-output `TfLiteTensorCopyToBuffer`.
- **Delegate arms.** `cpu` = interpreter-only baseline (no delegate
  attached). `xnnpack` = `TfLiteXNNPackDelegateCreate` with default
  options + `TfLiteInterpreterOptionsAddDelegate`, cleanup honored on
  session drop. `gpu-auto` and `ml-drift` return
  `runtime-error::unsupported("Phase 5 (…)")` — GPU wiring is
  explicitly out of Phase 2 scope.
- **Error taxonomy.** The 10-arm `TfLiteStatus` enum
  (`kTfLiteOk`/`Error`/`DelegateError`/`ApplicationError`/…) folds
  onto the joint 5-arm `runtime-error` variant. Load-path failures
  bias toward `invalid-model`; execute-path (`ctx.starts_with("execute
  ")` / `"invoke"`) failures bias toward `execution-failed`.
  `kTfLiteApplicationError` → `invalid-input`, `kTfLiteUnresolvedOps`
  → `unsupported`.
- **`litert-bench-native` crate.** Clap-driven CLI, mirrors
  cognition's `executorch-bench-native` output line. Runs `--legs
  cpu,xnnpack` by default (`--legs` accepts the two Phase-2 arms),
  `--warmup 3` + `--runs 10` defaults, emits one `BENCH:` line per
  leg. Uses a pared-down `BenchSession` FFI helper exposed from the
  runtime crate (deliberately bypasses the WIT surface so the timing
  is not contaminated by the WIT bytes-in/bytes-out copy).
- **`justfile` recipe** `just bench-native` — sensible defaults on
  the model path (matches the `cognition-models/mobilenet-v2-litert/`
  layout convention), env-var overrides (`LITERT_BENCH_MODEL`,
  `LITERT_BENCH_LEGS`, `LITERT_BENCH_RUNS`, `LITERT_BENCH_WARMUP`).
- **Scripts.** `scripts/build-tflite-c.sh` runs the CMake incantation
  to produce `libtensorflowlite_c.{so,dylib}` in a `cmake_build_c_api/`
  directory. `scripts/download-fixture.sh` fetches the MobileNetV2 1.0
  224 `.tflite` from TF Hub into
  `~/git/cognition-models/mobilenet-v2-litert/`.

## Success-criteria check

| Criterion | Result |
|-----------|--------|
| `cargo check --workspace` still passes on stub build | PASS |
| `cargo check --workspace` passes with `LITERT_LIB_DIR` set (linked mode) | PASS |
| `cargo build --release -p litert-runtime-native` (stub) | PASS |
| `cargo build --release -p litert-bench-native` (stub) | PASS |
| `cargo build --target wasm32-wasip1 --workspace` | PASS |
| `just bench-native` MobileNetV2 CPU + XNNPACK numbers | **BLOCKED** — see §"Fixture and library block" below |

## Bindgen surface picked — TFLite C API, not LiteRT C API

Phase 1's FINDINGS doc left the choice open between the newer
`litert/c/` API and the historically-supported `tflite/c/` API. Both
ship inside the LiteRT umbrella tree; LiteRT is currently the
rebrand of TFLite. Inspected both surfaces on 2026-08-22:

| Surface | Entry point | Verdict |
|---------|-------------|---------|
| `~/git/LiteRT/litert/c/` | `LiteRtCompiledModel` + `LiteRtEnvironment` + `LiteRtOptions` | Fresh (dated 2024/2025 in file headers). Requires the *full* LiteRT C++ dependency graph (KleidiAI, ML Drift, XNNPACK, FlatBuffers, cpuinfo, Ruy, FP16, Abseil, Eigen, farmhash, …) — see build block below. Adds `LiteRtTensorBuffer` — a GPU-first buffer abstraction that's the right long-term shape but requires the environment/option scaffolding to use. |
| `~/git/LiteRT/tflite/c/` | `TfLiteInterpreter` (classical) | Stable ABI boundary since 2018. Same `.tflite` flatbuffer format LiteRT ingests. Buildable in isolation via `cmake -S tflite --target tensorflowlite_c` — the target we compile ships as a single shared library. |

Picked `tflite/c/`. Rationale, in weight order:

1. **Buildability.** `tflite/c/` reaches the `tensorflowlite_c`
   library through a targeted CMake target that bundles interpreter +
   XNNPACK. `litert/c/` requires the entire LiteRT tree to configure —
   that's the block that surfaced in this session (see §"LiteRT build
   integration" below).
2. **Byte compatibility.** LiteRT `.tflite` / `.litertmodel` bytes
   parse under both surfaces — the format is the flatbuffer schema
   both APIs share. No user-facing capability loss from picking the
   older API.
3. **Bindgen simplicity.** The classical API is narrower — 4 headers,
   ~1,796 lines of generated Rust. `litert/c/` would drag in the
   `LiteRtTensorBuffer` / `LiteRtEnvironment` / `LiteRtOptions`
   surface plus their dependents. The Phase-1 findings note "bindgen
   over cxx" already; this makes it "bindgen over the smaller
   surface".
4. **Path preserved for `litert/c/` v0.2.** The
   `litert-runtime-native` crate can add a second bindgen invocation
   (behind a `--cfg litert_c_api_full`) when we need
   `LiteRtTensorBuffer` for zero-copy GPU delegate wiring in Phase 5.
   Nothing in the current shape blocks that upgrade.

## LiteRT build integration — env-var to prebuilt, not CMake-in-build.rs

The `build.rs` reads `LITERT_LIB_DIR` (mandatory for linking),
`LITERT_INCLUDE_DIR` (optional; defaults to `$HOME/git/LiteRT`), and
`LITERT_LINK` (optional; `0` to disable the link step for docs
builds). Matches the ExecuTorch peer's `EXECUTORCH_RS_*_LIB_DIR`
env-var-to-prebuilt discipline.

Chose env-var over CMake-in-build.rs for one hard reason: **cmake
configure on the LiteRT tree is not viable inside a `cargo build`.**
Detail below.

When `LITERT_LIB_DIR` is UNSET, `build.rs` writes a 1-line stub
`bindings.rs`, does not emit the `--cfg litert_linked` flag, and
`src/lib.rs`'s FFI paths short-circuit to
`runtime-error::internal-error("built as stub …")`. This keeps
`cargo check --workspace` green on fresh checkouts and preserves the
"crate compiles everywhere" discipline of the ExecuTorch peer.

### Fixture and library block

Attempted the smallest useful CMake configure on 2026-08-22:

```bash
cmake -S ~/git/LiteRT/tflite -B /tmp/tflite-build-probe \
      -DCMAKE_BUILD_TYPE=Release \
      -DTFLITE_ENABLE_XNNPACK=ON \
      -DTFLITE_C_BUILD_SHARED_LIBS=OFF \
      -DTFLITE_ENABLE_INSTALL=OFF \
      -DTFLITE_ENABLE_RUY=ON
```

After **~5 minutes**: the configure step had already downloaded
**~1.5 GB** of transitive dependencies into `_deps/` (Abseil,
cpuinfo, Eigen, farmhash, FP16, fft2d, FlatBuffers +
flatbuffers-flatc, XNNPACK, plus flatbuffers-build) and had NOT yet
completed the configure step. Killed the probe per the "STOP if
CMake >5 min or requires large downloads" constraint recorded in
this session's brief.

Consequences:

- Phase 2 **does not ship live bench numbers** for MobileNetV2 on
  CPU + XNNPACK. Scaffold + link discipline landed, waiting on a
  user-driven `libtensorflowlite_c.{so,dylib}` build.
- `scripts/build-tflite-c.sh` documents the exact incantation for the
  user to run outside the constrained session; it scopes the build to
  `--target tensorflowlite_c` so the produced artifact is single
  library. Once the user runs it and exports `LITERT_LIB_DIR`, `just
  bench-native` should Just Work.
- No MobileNetV2 `.tflite` fixture was materialized either — same
  session budget. `scripts/download-fixture.sh` fetches
  `mobilenet_v2_1.0_224.tflite` from TF Hub
  (`storage.googleapis.com/download.tensorflow.org/…`) into the
  `~/git/cognition-models/mobilenet-v2-litert/` layout convention.

Both the library-build and fixture-download are one-shot operations
the user runs once per host; recording them as scripts in-tree so the
sequence is reproducible for the Phase 3 kickoff.

## No upstream patches applied

`~/git/LiteRT/` is untouched — nothing in `patches/` was needed for
this phase because:

- We link at the C-ABI level; the C API of `libtensorflowlite_c` is
  what LiteRT commits to as a stable interface. No source changes
  required to reach it.
- The bindgen invocation reads the LiteRT tree as-is (via
  `LITERT_INCLUDE_DIR` = `$HOME/git/LiteRT` default).
- No wasi-sdk / emscripten guards fired yet (they fire in Phase 3
  when we point the wasi-sdk toolchain at the same tree).

Phase 3 is where the patch series starts. See §"Open questions for
Phase 3" below.

## Delegate coverage vs the WIT enum

| Arm | Phase 2 status |
|-----|----------------|
| `cpu`      | Wired. No delegate attached; interpreter-only. |
| `xnnpack`  | Wired. Default `TfLiteXNNPackDelegateOptionsDefault()`; auto-thread-count. |
| `gpu-auto` | `runtime-error::unsupported("Phase 5 …")` — GPU wiring is Phase 5. |
| `ml-drift` | `runtime-error::unsupported("Phase 5 …")` — WebGPU wiring is Phase 5. |

The `unsupported` responses are load-time (in `attach_delegate`) so
callers see the failure before spending time on tensor conversion.
Same shape as the ExecuTorch peer's phase-gated backend rejection.

## Multi-signature discovery — v0.1 = single default signature only

`session::signature-names` returns `[""]` (unnamed default
signature). `session::input-names(sig)` and `output-names(sig)` accept
`sig == ""` only; other names get `runtime-error::invalid-input`.
Rationale: TFLite's classical C API does not expose
`Interpreter::signature_keys()` — that's a C++ symbol. Multi-
signature support requires either the `litert/c/` API (which has
`LiteRtGetModelSignature*` accessors) or reaching into the C++
`Interpreter` via a small C shim.

Not a Phase-2 blocker for MobileNetV2 (single-signature model) or for
any of cognition's near-term LiteRT consumers (`nomic-embed` /
`e5-small`, none of which use SignatureDef multi-graph exports).
Tracked in §"Open questions for Phase 3".

## Convenience API for the bench crate

`litert_runtime_native::BenchSession` is a small non-WIT surface
exposed for the bench binary:

```rust
pub struct BenchSession { … }
impl BenchSession {
    pub fn open(model_bytes: &[u8], delegate: BenchDelegate) -> Result<Self, String>;
    pub fn input_shape(&self) -> Vec<usize>;
    pub fn input_numel(&self) -> usize;
    pub fn run(&mut self, input_f32: &[f32]) -> Result<BenchOutput, String>;
}
```

Deliberately outside the WIT boundary — the WIT `run` path copies
tensor payloads twice (guest→host bytes, host→guest bytes) which is
correct for cross-language calls but would inflate the bench
numbers. The bench uses `TfLiteTensorCopyFromBuffer` /
`TfLiteTensorCopyToBuffer` directly against the same interpreter
across all warm iterations — one interpreter, N invokes, no per-iter
alloc.

Matches the ExecuTorch peer's `executorch-bench-native/src/main.rs`
discipline where the crate wraps `executorch::module::Module` (the
high-level API) directly rather than going through the wasi:nn
composed lane.

## Open questions for Phase 3 (wasi-sdk build)

- **Wasi-sdk configure block.** The classical `cmake -S tflite`
  configure downloads ~1.5+ GB of transitive dependencies (Abseil,
  Eigen, XNNPACK, Ruy, FP16, farmhash, fft2d, FlatBuffers, cpuinfo,
  …). Phase 3 needs a way to pin those dependencies to already-
  downloaded snapshots so a wasi-sdk build doesn't re-download them
  under the emscripten toolchain — the executorch peer's
  `scripts/build-wasi-sdk.sh` had a similar problem and solved it by
  pointing at a pre-populated `_deps/` cache.
- **XNNPACK under `wasi-sdk-p2-threads`.** The XNNPACK build spawns
  a pthreads pool at delegate init time. wasi-sdk-p2 doesn't ship
  `pthread_create`; wasi-sdk-p2-threads does but the ABI is different
  from Linux pthreads. Executorch's Phase-1 lane landed patch 0003
  (threadpool guard) for this; LiteRT's XNNPACK integration reuses
  much of the same upstream code, so the patch surface should be
  similar. First-attempt list to check:
    - `pthreadpool_create` under wasi-sdk — likely needs a stub or
      the `TFLITE_XNNPACK_DELEGATE_FLAG_TRANSIENT_INDIRECTION_BUFFER`
      guard.
    - `_beginthreadex` (Windows-flavor threadpool) — should not
      compile in on wasi paths but confirm.
- **Missing wasi syscalls.** TFLite calls `mmap` at model-load time
  (through the flatbuffer verifier's zero-copy path). wasi-sdk-p2
  does not ship `mmap` — need either a `read`-into-Vec fallback or a
  guard around the mmap path. Confirm which fires first at link
  time.
- **Multi-signature discovery.** Whether Phase 3 picks up a second
  bindgen invocation targeting the `litert/c/` API's
  `LiteRtGetModelSignature*` (adds ~200-300 lines of bindings, needs
  the full LiteRT build) or lands a small C shim over
  `Interpreter::signature_keys()` (adds a `.cc` file, needs `cc`
  build.rs step). Load-bearing for any multi-signature model — irrelevant
  for MobileNetV2 / ImageNet-flavored consumers.
- **`.litertmodel` container format.** Phase-1 FINDINGS flagged this
  as an open question. The classical TFLite C API's
  `TfLiteModelCreate` accepts only `.tflite` bytes. `.litertmodel`
  parsing lives in `litert/c/litert_model.h`. If cognition's LiteRT
  consumers end up needing `.litertmodel` (they don't today; every
  known artifact target is `.tflite`) this is another push toward a
  second bindgen invocation.

## Repos + pins (delta from Phase 1)

| Repo | Pin | Delta |
|------|-----|-------|
| LiteRT | HEAD `f6745779` (unchanged) | No source changes; bindgen reads headers. |
| bindgen (build-dep) | `0.71` | New in Phase 2. Feature set: `runtime` only (loads libclang at build time via `dlopen`, does not statically link it). |
| clap (bench-dep) | `4` (derive) | New in Phase 2, bench-crate only. |
| Everything else | unchanged from Phase 1 | wasmtime `47.0.2`, `wit-bindgen-rt` `0.44`, Rust `1.85`. |

## Deferred to Phase 3+

- wasi-sdk build of `libtensorflowlite_c` + XNNPACK. Patch surface
  gets recorded in `patches/` starting Phase 3.
- ML Drift wasi-sdk build for the `ml-drift` delegate arm — Phase 5.
- GPU delegate wiring (`gpu-auto` / `ml-drift`) against
  `browser:webgpu@0.8.0`. Phase 5.
- Multi-signature dispatch (`session::signature-names` returning
  more than `[""]`) — Phase 4 or Phase 5, gated by whether a
  consumer needs it.
- Cognition-side wiring — Phase 4. Same shape the ExecuTorch peer's
  `CONTRIBUTING.md` documents.

## Post-hoc addendum (Phase 2.5b)

The "Fixture and library block" above shipped without live bench
numbers because `scripts/build-tflite-c.sh` failed to produce a
`tensorflowlite_c` target — not (only) a dep-download timeout, but a
structural stale in `~/git/LiteRT/tflite/c/CMakeLists.txt`. See
[`PHASE_2_5B_FINDINGS.md`](PHASE_2_5B_FINDINGS.md) for the fix
(`patches/0001-tflite-c-cmakelists-litert-layout.patch`), the
`_deps/` reuse discipline, and the first real MV2 CPU + XNNPACK
numbers.
