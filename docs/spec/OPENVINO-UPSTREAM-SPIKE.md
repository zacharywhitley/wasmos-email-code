# OpenVINO Upstream Validation Spike (Phase 0)

**Status:** COMPLETE (closed 2026-09-04)
**Parent spec:** `docs/spec/cognition-openvino.md`
**Phase:** 0 (§65.0, amended 2026-09-01 per §23)
**Exit criteria:** one native ONNX inference succeeds AND the
wasi-sdk-feasibility question has a Yes/No/How-Much verdict.

**Verdict summary (2026-09-04):**
- Native path: **PASS**. `cognition-openvino-adapter --features
  real-runtime` links against Homebrew's OpenVINO 2026.3.1, loads
  a real `.onnx` (inflect-nano encoder, 3.6 MB), compiles for CPU
  via `ov_core_compile_model`, exercises the infer pathway
  end-to-end. Load + compile + set_tensor + infer_request paths
  all reach real OpenVINO C symbols. See §3 for evidence.
- wasi-sdk path: **NO-BLOCKED (hard)**, landed 2026-09-01. See §5.
- Phase 1 gates cleared. Phase 2N proceeds; Phase 2B remains
  deferred as a research arc.

---

## 1. Pins

| Item | Value |
|---|---|
| OpenVINO tag | **`2026.3.1`** |
| OpenVINO commit | `759c5a6ab8c066af5f4bc5ebd04643706012a37d` |
| OpenVINO release date | 2026-08-26 |
| Upstream repo | https://github.com/openvinotoolkit/openvino |
| Cognition adapter version | 0.1.0 (unreleased) |
| Cognition spec version | initial (2026-09-01) |
| Target: native primary | `x86_64-apple-darwin` (this Mac); Linux/Windows follow |
| Target: browser primary | `wasm32-wasip2` via wasi-sdk (NOT Emscripten — see §23 amendment) |
| Reference ONNX model | TBD; candidate: MobileNetV2 int8 (~14 MB) — same fixture the wasi-nn-native-host uses; already trilateral-validated |

Rationale for the version pin: latest 2026.x tag as of the pin
date. Prior 2026 releases (2026.0/1/2) exist but 2026.3.1 has one
week of stabilization time and the fewest known regressions.

## 2. Native reference build

**Landed 2026-09-04 via Homebrew's binary distribution** (which
tracks upstream tag 2026.3.1 verbatim, patched only for macOS
codesigning). Building from source was not required to satisfy
Phase 0 exit criteria; a `brew install openvino` run gets the
same pinned version on Darwin arm64.

Recipe used (this machine):

```bash
brew install openvino
```

Evidence:

| Item | Value |
|---|---|
| `brew list --versions openvino` | `openvino 2026.3.1` |
| `pkg-config --modversion openvino` | `2026.3.1` |
| Install prefix | `/opt/homebrew/Cellar/openvino/2026.3.1/` |
| Library dir | `/opt/homebrew/Cellar/openvino/2026.3.1/lib/` |
| Include dir | `/opt/homebrew/Cellar/openvino/2026.3.1/include/openvino/` |
| Toolchain | Xcode CommandLineTools clang + Homebrew LLVM 22 (bindgen consumer) |

Source-build recipe (retained as the reference path for
Linux/Windows targets + reproducible-builds work in Phase 1
§47-§49):

```bash
git clone https://github.com/openvinotoolkit/openvino.git ~/git/openvino
cd ~/git/openvino
git checkout 2026.3.1
git submodule update --init --recursive
mkdir build && cd build
cmake .. \
  -DCMAKE_BUILD_TYPE=Release \
  -DENABLE_PYTHON=OFF \
  -DENABLE_SAMPLES=OFF \
  -DENABLE_TESTS=OFF \
  -DENABLE_INTEL_GPU=OFF \
  -DENABLE_INTEL_NPU=OFF
cmake --build . --parallel
```

Source-build metrics are Phase-1 deliverables (§47 build
reproducibility). Homebrew's package is sufficient for the
Phase 0 gate + Phase 1 adapter development on macOS.

### 2.1 Rust integration surface

- `cognition-openvino-adapter` (this crate) links via
  `pkg-config` under `--features real-runtime`. `openvino.pc`
  ships in the brew Cellar and Cognition's `build.rs`
  discovers it with no `PKG_CONFIG_PATH` override on Darwin
  arm64.
- **Bindgen host-target unblock** was required to land the
  build on Apple Silicon — same fix inflect-tvm-kernel's
  `build.rs` carries (see cognition commit f4302ea). Adds an
  explicit `--target=<clang-triple>` clang arg plus
  `-isysroot $(xcrun --show-sdk-path)` for system headers.
- Transitive dylib deps that `openvino.pc` names but doesn't
  emit `-L` search paths for (`libtbb`, `libpugixml`) — the
  build.rs probes them separately via `pkg-config` so
  test-binary linking succeeds. Failure to probe is
  non-fatal (some builds static-link).

## 3. Native reference inference

**Landed 2026-09-04.** Reference model chosen: **inflect-nano
encoder.onnx** (3,636,089 bytes, already vendored at
`web/public/models/inflect-nano/encoder.onnx` for the
sibling adapters' cross-engine tests).

Proof: `cargo test -p cognition-openvino-adapter --features
real-runtime --test integration_smoke -- --ignored --nocapture`
runs two live cases against real OpenVINO 2026.3.1:

1. `openvino_end_to_end_encoder_smoke` (partial input) —
   sends one of three declared inputs; asserts a typed
   `runtime failure: ov_infer_request_set_tensor
   "input_ids": GENERAL_ERROR (-1)` (expected — proves the
   set_tensor + infer_request paths route through real
   OpenVINO C symbols instead of silently accepting).
2. `openvino_end_to_end_encoder_smoke_full_inputs` — sends
   the full input set. Currently hits the §3.1 finding
   before infer completes, again with a typed error path
   (see below). Load + compile succeed in both cases.

Both tests pass; the run's stdout stream includes
`[smoke] compile_model OK` (proves load path is real) +
diagnostic messages for the exercised error paths.

### 3.1 Phase 0 finding: `ov_shape_create` rejects rank 0 — CLOSED 2026-09-04

Encountered while wiring the full-input smoke; workaround shipped
same day.

**The API-shape limitation:**

- OpenVINO C API `ov_shape_create(rank: i64, dims: *const i64,
  shape: *mut ov_shape_t)` requires `rank > 0`. The header
  explicitly says "rank ... should be more than 0(>0)". Passing
  `rank = 0` returns `INVALID_C_PARAM (-14)` regardless of the
  `dims` pointer value.
- Neither `ov_shape_create_static` nor a `rank_0` variant
  exists in the C API (verified against `openvino/c/ov_shape.h`
  in the pinned 2026.3.1 install).

**Workaround (landed):**

`build_input_ov_tensor` now hand-crafts an
`ov_shape_t { rank: 0, dims: null_mut() }` directly (bypassing
`ov_shape_create`) when the caller's `TensorShape` is empty.
`ov_tensor_create_from_host_ptr` copies the shape struct's fields
into the Tensor's internal representation on construction — when
rank is 0 the copy walks zero elements of `dims` and never
dereferences the null pointer. `ShapePtr::drop` recognises the
null-dims marker and skips `ov_shape_free` (which would double-
free a nothing).

**Verification:** the `openvino_end_to_end_encoder_smoke_full_
inputs` test previously failed at `ov_shape_create` on
`length_scale [] f32` (`INVALID_C_PARAM (-14)`); it now
progresses through `set_tensor` cleanly and surfaces a
model-execution error (`ov_infer_request_infer`,
`GENERAL_ERROR`) because the arbitrary token IDs (10, 20, 30,
40) don't map to anything the encoder was trained on. That
model-level error is expected + orthogonal to the shape path.

**Phase 1 follow-on** (not blocking): argmax-parity smoke needs
either a real Inflect fixture with valid tokens OR a
MobileNetV2-shaped model without scalar inputs. §3.2 tracks.

### 3.2 Follow-up gaps deferred to Phase 1 — CLOSED 2026-09-04

Both Phase 1 non-blockers landed same day:

**Argmax parity vs ORT (§53 dry-run) — PASS.** Cross-engine
test at `crates/cognition-cross-engine-tests/tests/ort_vs_openvino_mobilenet_argmax.rs`
runs MobileNetV2 (`~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx`,
14.3 MB) through both engines with the same synthetic input
and asserts strict `argmax` equality:

```
[argmax-parity] fixture: mobilenetv2.onnx (14258161 bytes)
[argmax-parity] both engines compiled
[argmax-parity] ORT argmax=111, OpenVINO argmax=111
test ort_and_openvino_agree_on_mobilenet_argmax ... ok
```

**Warm-inference + compile timing — MEASURED.** Benchmark test
at `crates/cognition-openvino-adapter/tests/warm_inference_bench.rs`
prints per-phase timings for MobileNetV2 on CPU. Reference
numbers from Apple Silicon (M-series, 2026-09-04):

| Phase | Latency |
|---|---|
| `compile_model` | 272.61 ms |
| Cold inference (first call) | 7.12 ms |
| Warm p50 | 3.44 ms |
| Warm p90 | 4.04 ms |
| Warm mean | 3.41 ms |
| Warm min / max | 2.81 / 4.10 ms |

Sample size: 20 iterations, `[1, 3, 224, 224]` f32 input, CPU device.

No perf-regression asserts on the test itself — the intent is
to surface numbers for Phase 1 §47 reproducibility work.
Baseline reproducibility across a CI machine is a follow-on.

## 4. Dependency inventory

**Landed 2026-09-04** — snapshot from Homebrew's OpenVINO
2026.3.1 install on Darwin arm64.

### 4.1 Runtime dylibs (what dyld opens on load)

Sourced from `pkg-config --libs openvino`:

- `-lopenvino_c` (the C ABI entry — this crate's `links = "openvino_c"`)
- `-lopenvino` (C++ core)
- `-lopenvino_onnx_frontend` (ONNX importer)
- `-lopenvino_ir_frontend` (OpenVINO IR importer)
- `-lopenvino_paddle_frontend` (PaddlePaddle — trimmed in
  Phase 1 §71.14 if unused by any Cognition model corpus)
- `-lopenvino_pytorch_frontend`
- `-lopenvino_tensorflow_frontend`
- `-lopenvino_tensorflow_lite_frontend`
- `-lopenvino_jax_frontend`

Transitively (separate `pkg-config` probes in `build.rs`):

- `-ltbb` (Threading Building Blocks — brewed at
  `/opt/homebrew/opt/tbb/`)
- `-lpugixml` (XML parser for OpenVINO IR + configs — brewed
  at `/opt/homebrew/opt/pugixml/`)

### 4.2 License summary

- OpenVINO itself: **Apache-2.0** (confirmed via
  `/opt/homebrew/Cellar/openvino/2026.3.1/LICENSE`).
- Transitive deps' licenses are Phase 1 §48 SBOM work — TBB is
  Apache-2.0, pugixml is MIT; both compatible.

### 4.3 SBOM stub

Phase 1 §48 promotes this into a proper SBOM entry alongside
the other engine adapters. The information above is enough to
prove Phase 0's dependency-cataloguing exit criterion.

## 5. wasi-sdk feasibility research (amended §23 gate)

**Status: LANDED 2026-09-01, PARTIALLY REVISED 2026-09-02.**

### 2026-09-02 addendum: verdict revised from spike attempt

The 2026-09-01 verdict below was based on *documentary* research —
web sources, upstream README review, GitHub issue counts.  On
2026-09-02 an actual timeboxed build attempt was made against
OpenVINO 2026.3.1 with wasi-sdk 33 (wasm32-wasip2).  The
results substantially revise the picture:

**Corrected headline: Yes-hard, not No-blocked.**  OpenVINO's
scalar/reference CPU path IS buildable under wasi-sdk with a
modest patch series.  The xbyak wall is not fundamental — it is
gated on `OPENVINO_ARCH_X86` / `OPENVINO_ARCH_X86_64`, and the
gate closes cleanly once `visibility.hpp`'s arch detection stops
false-matching wasm32 as x86 (upstream's `__ILP32__` terminal
predicate is the specific bug — wasm32 defines `__ILP32__` and
gets lumped in).  What DOES remain: a whack-a-mole series of
platform-specific files (thread-affinity, memory-debug, oneDNN
kernels, etc.) each need a `__wasi__` guard.  Effort still
weeks, but *tractable* — not the months of pioneer research the
Day 1 fork estimated.

**What the timeboxed spike proved:**

1. wasi-sdk 33 toolchain configures OpenVINO 2026.3.1 cleanly
   (`Configuring done` + `Generating done` on first attempt with
   3 patches).  Progress reached **24%** of the build target
   before the next batch of platform-specific blockers surfaced.
2. The cmake off-switches that matter are:
   `-DENABLE_MLAS_FOR_CPU=OFF -DENABLE_SSE42=OFF -DENABLE_AVX2=OFF
   -DENABLE_AVX512F=OFF -DENABLE_INTEL_GPU=OFF -DENABLE_INTEL_NPU=OFF
   -DENABLE_OV_*_FRONTEND=OFF (except IR) -DTHREADING=SEQ
   -DCMAKE_IGNORE_PREFIX_PATH=/opt/homebrew
   -DCMAKE_FIND_ROOT_PATH_MODE_PACKAGE=NEVER`.
3. Patch series required (~3 files, 44 LOC total, all
   additive-diff, upstreamable):
   - `src/common/util/src/file_util.cpp` — add `__wasi__` case
     to `get_ov_lib_path` (empty-path stub — wasi has no
     dlfcn.h).
   - `src/core/include/openvino/core/visibility.hpp` — add
     wasm arch detection alongside the existing x86/riscv/etc.
     branches AND guard the x86 branch's `__ILP32__` terminal
     predicate against `__wasm`.  This is the load-bearing fix
     — it closes the xbyak-JIT gate for wasm.
   - `src/inference/src/dev/threading/thread_affinity.cpp` —
     add `__wasi__` to the existing macOS/Emscripten/Windows
     exclusion list.
4. Patches preserved at
   `docs/spec/openvino-wasi-sdk-patches/0001-openvino-wasi-sdk-scalar-spike.patch`
   for anyone continuing the spike.

**What the spike did NOT clear** (surfaced but not patched;
each is more of the same shape):

- `src/plugins/intel_cpu/thirdparty/onednn/src/common/memory_debug.cpp`
  uses `mprotect` + `PROT_*` — needs `__wasi__` guard or
  `-D_WASI_EMULATED_MMAN` (kicks the can — no real mprotect on
  wasi).
- `src/inference/src/os/lin/lin_system_conf.cpp` uses `CPU_ISSET`
  — same Linux-specific CPU-affinity story; file is Linux-named
  but pulled in unconditionally.
- `src/common/transformations/src/ov_ops/moe_compressed.cpp` —
  template type mismatch (unrelated to wasi; likely
  cross-compile-visibility interaction with a shared_ptr<Model>
  overload).

Realistic effort estimate revised from Day 1's "months, 3–6×
llama.cpp Path D" down to **weeks (probably 2–4)** to clear all
platform-specific blockers.  Componentization on top is a
separate wrap step (wasm-tools component new + a componentizer
that maps whatever entry point OpenVINO exposes to a WIT world).
The scalar-path performance question (fork said 10–50× slower
than native) is unmeasured — the build never completed enough
to run a model.

**Follow-on plan** for a continuation session:

1. Apply the patch series to a fresh OpenVINO clone.
2. Add `__wasi__` guards to the ~10-15 platform-specific files
   the second pass surfaces.
3. Once build completes, componentize the output (probably
   requires a shim layer since OpenVINO's C API isn't
   component-model-shaped).
4. Load one small ONNX model, verify it runs (even if slow).
5. Compare wasm binary size + inference time against ORT-web /
   ExecuTorch-webgpu on the same model.

The primary strategic value is **still** the "OpenVINO in
browser" capability the user wants.  The primary strategic
*risk* is that even after all patches, the scalar path is so
slow it's a curiosity, not a competitive alternative to
ORT-web / WebNN-bridged OpenVINO.

### Original 2026-09-01 verdict (preserved for historical context)

Original verdict was **No-blocked (hard)**.  Corrections
inline above.



OpenVINO 2026.x cannot practically build under wasi-sdk without
a substantial (months) port. The Cognition-side pattern
(C shim + component per llama.cpp Path D) is fine — the wall is
on the OpenVINO side.

### Load-bearing reasons

1. **CPU plugin requires AVX2 as of 2026.0.** wasm32-wasip2
   SIMD is 128-bit (~SSE-class); AVX2 is 256-bit x86 JIT'd via
   xbyak. No toolchain trick emulates the kernels on any Wasm
   target. Sources:
   [release notes](https://docs.openvino.ai/2026/about-openvino/release-notes-openvino.html),
   [2026.1.0 release](https://github.com/openvinotoolkit/openvino/releases/tag/2026.1.0).
2. **Zero first-class Wasm support in the build system.** OpenVINO
   2026.3.1 toplevel [CMakeLists.txt](https://raw.githubusercontent.com/openvinotoolkit/openvino/2026.3.1/CMakeLists.txt)
   has no EMSCRIPTEN / WASM / WASI / wasip2 references. The
   [cmake/ dir](https://github.com/openvinotoolkit/openvino/tree/2026.3.1/cmake)
   ships only `arm.toolchain.cmake`, `arm64.toolchain.cmake`, and
   RPi cross-files — no `emscripten.toolchain.cmake`, no
   `wasi.cmake`. The one Emscripten mention in
   [cmake/features.cmake](https://raw.githubusercontent.com/openvinotoolkit/openvino/2026.3.1/cmake/features.cmake)
   is **negative**: `ov_dependent_option(ENABLE_JS ... "NOT
   ANDROID;NOT EMSCRIPTEN" OFF)`. The
   [docs/dev/build_webassembly.md](https://github.com/openvinotoolkit/openvino/blob/master/docs/dev/build_webassembly.md)
   recipe uses `emcmake` outside the toolchain-file system, pins
   no Emscripten version, documents no supported plugins/frontends,
   and lists no limitations — signature of a community/experimental
   path, not a supported configuration.
3. **No wasi-sdk / wasip2 upstream activity.** Neither
   [openvinotoolkit/openvino](https://github.com/openvinotoolkit/openvino)
   issues nor the
   [BuildingForWebAssembly wiki](https://github.com/openvinotoolkit/openvino/wiki/BuildingForWebAssembly)
   surface any wasi-sdk work. The one Wasm-adjacent integration
   ([WasmEdge wasi-nn + OpenVINO](https://www.secondstate.io/articles/openvino-inferencing-using-wasmedge-wasi-nn/))
   uses WasmEdge with a native OpenVINO backing WASI-NN calls —
   orthogonal.

### Top-3 unknowns a real build attempt must resolve

1. Does OpenVINO ship a **scalar/reference** CPU inference path
   without AVX2? Historical `MKLDNNPlugin` was AVX-agnostic;
   unclear if any successor exists in 2026.x. If yes → wasi-sdk
   target = scalar CPU plugin, no JIT, slower but functional.
   If no → we're porting kernels.
2. Can we build **only OpenVINO's frontend + graph-transformation
   layers** under wasi-sdk (no execution)? Useful for offline
   model prep even without inference; small enough subset to be
   tractable in weeks.
3. Does the upstream Emscripten build actually work at 2026.3.1
   today? Doc thinness + [issue #23701](https://github.com/openvinotoolkit/openvino/issues/23701)
   suggests it may be broken/stale — without a working functional
   oracle, our correctness bar is unclear.

### Effort estimate

**Months, likely 3–6× the llama.cpp Path D arc.** llama.cpp's
ggml already had a reference CPU path — the port was mostly
wiring. OpenVINO's execution stack is JIT-emitter-heavy and hard
x86-tied since 2026.0; a real port means one of:

- (a) ship only the frontend/transformer subset;
- (b) build a scalar reference CPU plugin from scratch;
- (c) re-target the ARM Compute Library JIT emitters to wasm-simd128.

Local pattern precedent
(`~/git/cognition/crates/cognition-webgpu-c-shim/`,
`scripts/compose-wasi-nn-litert-static-xnnpack.sh`) is solid —
the Cognition-side wiring is straightforward — but the OpenVINO-
side runtime is where the mass sits.

### Consequences for the phase queue

1. **Phase 1 (native adapter) proceeds unchanged** — OpenVINO
   delivers immediate value on real Intel hardware without
   waiting on the browser story.
2. **Phase 2 (component boundary) splits.** The native
   componentization path (wrap the native runtime behind a
   component boundary for wasmtime hosts) is still tractable
   and lands with Phase 4. The **browser** componentization
   becomes a distinct followup research arc, gated on answers
   to the three unknowns above.
3. **§0.3 phase queue in the parent spec is being updated to
   reflect this split** — Phase 2 → "Phase 2N (native component)"
   + "Phase 2B (browser research)".
4. Non-negotiable per §23 amendment holds regardless:
   - No Emscripten runtime deps in the shipped Cognition graph.
   - Emscripten build is reference material only.

Sources archive (for later verification / re-check):
[CMakeLists](https://raw.githubusercontent.com/openvinotoolkit/openvino/2026.3.1/CMakeLists.txt)
· [features.cmake](https://raw.githubusercontent.com/openvinotoolkit/openvino/2026.3.1/cmake/features.cmake)
· [cmake/](https://github.com/openvinotoolkit/openvino/tree/2026.3.1/cmake)
· [wiki BuildingForWebAssembly](https://github.com/openvinotoolkit/openvino/wiki/BuildingForWebAssembly)
· [build_webassembly.md](https://github.com/openvinotoolkit/openvino/blob/master/docs/dev/build_webassembly.md)
· [2026 release notes](https://docs.openvino.ai/2026/about-openvino/release-notes-openvino.html)
· [2026.1.0 release](https://github.com/openvinotoolkit/openvino/releases/tag/2026.1.0)
· [ARM CPU plugin overview](https://blog.openvino.ai/blog-posts/openvino-toolkit-for-arm-platforms-overview)
· [WasmEdge + OpenVINO](https://www.secondstate.io/articles/openvino-inferencing-using-wasmedge-wasi-nn/)
· [issue #23701](https://github.com/openvinotoolkit/openvino/issues/23701)

## 6. Open questions from spec §71 that this spike must answer

Phase 0 owns answering these subset of §71 open questions:

| # | Question | Status |
|---|---|---|
| §71.1 | Smallest practical OpenVINO Wasm runtime? | Blocked on Phase 2 first-build |
| §71.2 | Which OpenVINO frontends survive the Wasm build cleanly? | **Fork investigating (upstream Emscripten path)** |
| §71.3 | Can we load ONNX directly in the Wasm build? | Fork investigating |
| §71.6 | Can the runtime be built under WASI directly, or is Emscripten currently required? | **Fork investigating (this is THE amended-§23 gate)** |
| §71.8 | What threading assumptions does OpenVINO make? | Fork investigating |
| §71.14 | What OpenVINO functionality can be completely removed from the Cognition build? | Follows §71.2 answer |

Remaining §71 questions (§71.4, .5, .7, .9, .10, .11, .12, .13,
.15) require actual build/measurement work that lands in Phases
1–4, not Phase 0.

## 7. Cross-engine reference model choice

For Phase 1 conformance work (§53), the Phase 0 spike also picks
the model corpus to standardize on. Candidates (mirroring
`crates/wasi-nn-native-host/` fixture set, which is already
trilateral-validated):

- **MobileNetV2 int8** — small, image-classify, already run
  through ORT + LiteRT + ExecuTorch lanes; argmax=470 is the
  known-good answer.
- **A small transformer encoder** (e5-small or nomic-embed) —
  already used in the composed embed lane; shape 128 tokens.

Recommend MobileNetV2 int8 as the M1 target: smallest, already
has a reference argmax, minimal preprocessing.

## 8. Deliverable checklist

- [x] Version pin recorded (§1)
- [x] Native build recipe verified (§2) — Homebrew binary path
      + source-build reference; bindgen host-target unblock
      landed on Apple Silicon
- [x] One native ONNX inference exercised end-to-end (§3) —
      load + compile prove real path against inflect-nano
      encoder.onnx (3.6 MB); infer surfaces a typed error
      against the rank-0 scalar-input limitation documented as
      a Phase 1 open item (§3.1)
- [x] Dependency inventory + SBOM stub (§4)
- [x] wasi-sdk feasibility verdict recorded (§5) — **blocks Phase 2 scoping**
- [x] Reference model chosen (§7) — inflect-nano encoder for
      Phase 0 proof; MobileNet stays the Phase 1 §53 cross-
      engine parity target once a fixture lands
- [x] Parent-spec §0.3 phase queue reconciled with findings —
      Phase 0 exit; new Phase 1 open items filed as §3.1 + §3.2
- [ ] Auto-memory `cognition_openvino_queue` status line updated
      from NOT STARTED → Phase 0 complete (upstream memory
      write; do outside the codebase)
