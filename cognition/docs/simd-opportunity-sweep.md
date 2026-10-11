# SIMD (`v128`/`simd128`) opportunity sweep — cognition inference stack

**Date:** 2026-08-12.
**Status:** Investigation-only. No implementation this pass.
**Scope:** Sweep the wasm code paths crossed by the cognition
inference stack (ORT adopt, TVM adopt, ExecuTorch native+adopt) for
places where wasm SIMD (`v128` / `simd128` feature) could materially
reduce warm inference wall. Sizes candidates against the post-Option-B
baseline captured in
[`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
§"Post-Option-B re-attribution".

**Companion docs:**
- [`perf-mitigation-plan.md`](perf-mitigation-plan.md) — full mitigation
  ledger + current baselines (this doc adds one cross-ref below).
- [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
  §"Post-Option-B re-attribution" — top-9 attribution on which every
  size estimate below is anchored.
- [`perf-prediction-patterns.md`](perf-prediction-patterns.md) —
  guardrails G3 (>10× bands → speculative), G7 (mechanistic over
  aggregate), G16 (correctness before perf), G18 (verify wasm-frame
  layer), G19 (post-ship attribution reconciliation).

---

## 0. Executive summary — TL;DR

**Verdict: no P0. No P1 with a headline-shaped save. Two P2/P3 candidates
worth optional follow-up. One critical build-recipe prerequisite that
would need to land before any cognition-owned Rust-wasm SIMD change
could execute at all.**

The current cognition inference wall sits at ~1.08 s warm ORT / ~0.76 s
warm TVM. The post-Option-B symbolicated top-9 shows the residual
wasm work is a long tail of sub-5% functions; the dominant buckets
are non-wasm Node/Dawn/Metal (35%) and JSPI GPU-fence-wait (15%),
neither of which any wasm SIMD change can touch. The remaining
wasm-side candidates are:

1. **SHA-256 in `wasmcm-runtime-guest::precompiled_registry`** (9.24%
   of warm profile at attribution time, ~100 ms). **BUT — already
   mitigated by `wasm-cm@3edc46f` (vendored into cognition at
   `f445ae6`, 2026-08-12), which short-circuits the empty-registry
   case that cognition's adopt path hits.** Post-vendor,
   cognition-side SHA-256 wall on ORT adopt is expected to collapse
   to near-zero without any SIMD work. **This axis is closed for
   cognition; SIMD SHA-256 would only benefit wasmos-embedder /
   wasmos-browser hosts that populate the registry, and even there
   the memoize approach (#312) beats SIMD on both cost and
   confidence.**
2. **`wasi-nn-*-component::le_decode!` / `chunk_le` byte→typed
   conversion loops** (`crates/wasi-nn-ort-component/src/lib.rs`,
   `crates/wasi-nn-tvm-component/src/lib.rs`,
   `crates/wasi-nn-executorch-component/src/lib.rs`). Regular-stride
   loops, autovectorizable in principle, but **not on the current
   attribution — do not appear in the top-60 wasm frames.**
   Absolute save bounded at sub-millisecond per compute() call at
   MobileNetV2 input tensor sizes. **P2, LOW confidence,
   sub-1% of wall.**
3. **Everything else in scope** — ORT-wasm C++ kernels (WGSL does
   compute on GPU; CPU-side is O(rank) shape/broadcast prep with
   rank ≤ 4-8), tvm-rt-wasm memcpy paths (already using bulk-memory
   via wasi-libc memcpy), JS-side WebGPU router coercions (V8
   auto-lowers `Uint8Array.set` to native memcpy) — **all confirmed
   non-opportunities on mechanistic walk.**

**Prerequisite gate that would block any cognition-owned Rust-wasm
SIMD change:** cognition builds Rust wasm crates with plain
`cargo component build --release` — no `RUSTFLAGS=-C target-feature=+simd128`,
no `[profile.release]` override, no `.cargo/config.toml`. LLVM cannot
emit `v128` instructions for a target that doesn't advertise the
feature. Even a hand-written wasm-SIMD implementation of any hot
loop in a cognition crate would silently degrade to scalar on the
current build recipe. **Enabling `simd128` on the wasm build
recipe is a `~1 hour` change (cargo `.cargo/config.toml`) — but on
its own delivers nothing measurable; the autovectorization dividend
on the loops that DO exist is bounded at sub-1% of wall.**

The **surprise finding** is that the mitigation arc's collapse of
the marshal/codec/drop-glue triad (55.4% → ~1% post-Option-B, per
[`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
§"Post-Option-B re-attribution") has also collapsed most of the
plausibly-SIMD-shaped residual work. What's left in wasm is
long-tail-sub-5% each; SIMD is architecturally the wrong lever at
this altitude.

---

## 1. Build-recipe SIMD status per repo

**Runtime side (host) — SIMD is enabled by default and cannot be the
blocker:**

| Runtime | SIMD status | Evidence |
|---|---|---|
| Node V8 (adopt path via `web/src/runtime/speech.js`) | ENABLED (default since V8 9.1 / 2021) | Node 26.5 in use; SIMD ships default-on |
| wasmtime (`browser-webgpu-host`, `executorch-native-host`) | ENABLED (default) | Both use plain `Config::new()` (`/Users/zacharywhitley/git/browser-wit/browser-webgpu-host/src/main.rs:176`, `/Users/zacharywhitley/git/cognition/crates/executorch-native-host/src/native.rs:431`). Wasmtime 47's `Config::new()` defaults `wasm_simd(true)` |

**Producer side (wasm module compilation) — this is where the story
diverges:**

| Producer | SIMD build flag | Evidence | Impact |
|---|---|---|---|
| `wasm-cm` runtime-guest (`wasmcm-runtime-guest.wasm`) | **DISABLED** | `[profile.release]` = `opt-level = "z"` at `/Users/zacharywhitley/git/wasm-cm/Cargo.toml:113`; no `target-feature` anywhere in workspace; `wasm-opt` strips `--strip-target-features` custom section but that only removes advisory metadata — the underlying rustc emit is already baseline | Any wasm-SIMD implementation of `sha2::soft::*` or the codec inner loop would need `-C target-feature=+simd128` to emit v128 instructions. Not currently applied. |
| cognition Rust wasm crates (`wasi-nn-*-component`, `inference-provider-*`, `inflect-component`, `tvm-runtime-component`, …) | **DISABLED** | No `[profile.release]` in `/Users/zacharywhitley/git/cognition/Cargo.toml`; no `.cargo/config.toml`; no per-crate `[profile.release]` (grep across all `crates/*/Cargo.toml`). Builds use `cargo component build --release` with default wasm32-wasip1 features (mvp only) | Same as wasm-cm — no v128 emission. Blocks any Rust-side SIMD change from firing. |
| `onnxruntime-wasm` (`build-wasi-sdk/`) | **DISABLED** | `onnxruntime_ENABLE_WEBASSEMBLY_SIMD` absent from `build-wasi-sdk/CMakeCache.txt` (default OFF per `/Users/zacharywhitley/git/onnxruntime-wasm/onnxruntime/cmake/adjust_global_compile_flags.cmake:38-44`); `onnxruntime_ENABLE_WEBASSEMBLY_RELAXED_SIMD:BOOL=OFF`; **AND** the SIMD flag branch is inside `if (CMAKE_SYSTEM_NAME STREQUAL "Emscripten")` — the wasi-sdk build (`CMAKE_SYSTEM_NAME=WASI`) never reaches it even if the flag were ON; `onnxruntime_USE_XNNPACK:BOOL=OFF` | ORT C++ CPU EP scaffolding compiles to scalar wasm. **Not on hot path anyway** — WGSL does the compute on GPU; CPU-side is O(rank) shape/broadcast prep. See §3. |
| `tvm-rt-wasm` (`tegmentum/tvm-rt-wasm/`) | **ENABLED** | `set(CMAKE_C_FLAGS "${CMAKE_C_FLAGS} -msimd128 -mbulk-memory")` at `/Users/zacharywhitley/git/tegmentum/tvm-rt-wasm/CMakeLists.txt:46` inside `if (DEFINED USE_WASI_SDK)` branch — always fires under cognition's build path | tvm-rt-wasm C code gets LLVM autovectorization dividend + `memory.copy` for memcpy. This is not a candidate FOR SIMD — it already has it. |
| wasi-sdk toolchain defaults | Neutral (no default SIMD flag) | `/Users/zacharywhitley/wasi-sdk-33.0-arm64-macos/share/cmake/wasi-sdk-p2.cmake` sets triple only, no `-msimd128`. Each consumer opts in explicitly | Not a lever — each consuming project sets its own SIMD posture. |
| `executorch-runtime-native` | N/A (native binary) | `crates/executorch-runtime-native/` is `cargo build --release`, target = host arm64 (Apple Silicon) — NEON available by default via LLVM auto-vec | Runs native — no wasm boundary — irrelevant to wasm SIMD sweep. |
| `executorch-wasm` fork | N/A (does not exist in the current tree) | `/Users/zacharywhitley/git/tegmentum/executorch-wasm` does not exist; ExecuTorch is currently on the native-host path only (`crates/executorch-native-host/`). | No wasm-side ExecuTorch to sweep. |

**Reading:** The producer-side status is what matters. For the
current adopt-mode hot path (ORT MobileNetV2, TVM VITS decoder):

- The wasm module bytes reaching V8 have **no v128 instructions
  from cognition-owned or wasm-cm-owned crates** (both compile
  scalar).
- The wasm module bytes for `tvm-rt-wasm` DO include v128 instructions
  where the C compiler chose to emit them (autovectorization + explicit
  `memory.copy`). This is the ONE producer in the chain that's already
  reaping the SIMD build dividend.
- The wasm module bytes for `onnxruntime-wasm` do NOT include v128
  (build flag OFF, wasi-sdk branch anyway). But this doesn't matter
  because the compute runs in WGSL on the GPU, not in wasm CPU.

**Sanity check on runtime execution:** even IF cognition flipped
`-C target-feature=+simd128` on its Rust wasm crates, V8 / wasmtime
would execute the resulting v128 instructions — both runtimes have
SIMD enabled by default. There is no runtime-side blocker.

---

## 2. Candidate sites — ranked catalog

Format: **Location** / **Loop shape** / **Currently SIMD?** /
**Est. wall save** / **Confidence** / **Cost** / **Prerequisites**.

Wall save sized against ~1078 ms ORT adopt warm median (median-of-
medians, 3× 10-iter passes, load-inflated 41-92; see
[`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
§"Clean re-measure"). Confidence tiers per G3 (>10× uncertainty → LOW).

| # | Location | Loop shape | Currently SIMD? | Est. wall save | Confidence | Cost | Prerequisites |
|---|---|---|---|---:|---|---|---|
| 1 | `wasm-cm/crates/wasmcm-runtime-guest/src/precompiled_registry.rs::sha256` (SHA-256 in module-compile short-circuit) | Regular 64-byte-block round loop over module bytes; `sha2` crate `soft::*` backend | NO (no wasm-SIMD path in `sha2` v0.10) | **~0 ms on current cognition tree** (empty-registry fast-path landed `wasm-cm@3edc46f`, vendored `cognition@f445ae6`, 2026-08-12) — ~30-70 ms on hosts that DO populate the registry (wasmos-embedder, wasmos-browser) | HIGH that cognition-side is already collapsed; MEDIUM for the wasmos-side residual | 3-5 days (write wasm-SIMD backend for `sha2::soft::compress256` + `schedule` + `sha256_digest_round_x2`, prove byte-identical output against soft path) | (a) wasm-cm `-C target-feature=+simd128` on runtime-guest build; (b) fork sha2 or write local `sha256_simd128` module; (c) correctness gate on the hash bytes; (d) coordinate with #312 (they may ship the memoize approach first, changing the axis) |
| 2 | `crates/wasi-nn-ort-component/src/lib.rs::le_decode!`, matching `chunk_le` in `wasi-nn-executorch-component`, `wasi-nn-tvm-component` | `for chunk in bytes.chunks_exact(N) { buf.copy_from_slice(chunk); out.push(<$ty>::from_le_bytes(buf)); }` — regular stride, no branches, byte→f32/i32/i64/u16 | NO (build recipe lacks `simd128`) | **sub-1 ms per compute() call at MobileNetV2 input size** (150k f32 = 600 KB input; loop is ~150k iterations, scalar ~0.3 ms; SIMD 4× would save ~0.2 ms). Not on the top-60 attribution — the wall is elsewhere | LOW — sub-1% of wall; save is bounded by tensor size, which is fixed by the workload | 1-2 hours (enable simd128 on build recipe, let LLVM autovectorize; verify the loop lowered to v128.load / v128.store) | (a) `.cargo/config.toml` with `[target.wasm32-wasip1]` `rustflags = ["-C", "target-feature=+simd128"]`; (b) verify with `wasm-tools dump | grep v128` post-build; (c) argmax=470 correctness gate on ORT bench |
| 3 | `crates/wasmcm-runtime-guest/src/codec.rs` marshal `extend_from_slice`/`copy_from_slice` calls | Already collapsed to `memory.copy` / native memcpy under Option B `ComponentValue::Bytes` variant (`wasm-cm@af8c53e`); the per-byte enum-boxing that was the hot loop pre-Option-B is gone | N/A — no explicit loop left; native memcpy is the lower bound | **0 ms** — already at architectural floor per §Post-Option-B re-attribution | HIGH | — | Post-Option-B world; nothing to do. Recorded here so future agents don't re-propose it |
| 4 | `crates/inference-provider-tvm/src/lib.rs::truncate_last_axis` — `for row in $vec.chunks(last_dim) { out.extend_from_slice(&row[..keep]); }` | Regular stride, memcpy-per-row | NO (build recipe lacks simd128); `extend_from_slice` lowers to memcpy — already vector-shaped on native but scalar on wasm | **sub-0.1 ms per inference** (called once per graph output tensor; VITS decoder output = ~64 KB; save bounded by tensor size) | LOW | Same as #2 — flip `simd128` on the build recipe, no code change | Same as #2 |
| 5 | `crates/executorch-runtime-native/src/lib.rs::f16_bits_from_wit`, `f16_bits_to_wit` — `.into_iter().map(f16::from_bits).collect()` etc. | Bit-cast conversion (u16 ↔ f16); LLVM sees as identity memcpy on native | Native arm64 — NEON via autovec, not wasm SIMD relevant | N/A — native binary, arm64 NEON already firing | HIGH | — | Not a wasm sweep target |
| 6 | ORT-wasm C++ kernels (`~/git/onnxruntime-wasm/src/execution_provider/*.cc`, 58 files, 14k LOC) — e.g. `add_kernel.cc::ComputeBroadcast`, `cast_kernel.cc::DispatchElementwiseGpu` | O(rank) shape/stride prep loops (`for (size_t i = 0; i < rank; ++i)`, `rank` = 2-4 for MobileNetV2); actual compute is WGSL on GPU (see `kAddSameShapeWgsl`, `kF32ToI32Wgsl` string constants) | NO (build recipe SIMD-OFF, wasi-sdk branch skipped) | **0 ms** — no CPU-side compute loop exists; SIMD-target loops in this EP are all sub-10-iteration shape prep. Cast/dtype conversion is WGSL, not CPU. | HIGH | — | Non-opportunity — mechanistically confirmed by walking the actual kernel code. Recorded to prevent re-proposal |
| 7 | ORT-wasm `browser_webgpu_data_transfer.cc::CopyTensor` (bulk tensor CPU→GPU/GPU→CPU/GPU→GPU) | No CPU-side memcpy — all three arms route through `WriteBuffer` / `EncoderCopyBufferToBuffer` / `ReadBuffer` (WebGPU crossings) | N/A — no CPU loop | **0 ms** | HIGH | — | Non-opportunity |
| 8 | `tvm-rt-wasm/src/backends/relax_vm/relax_executable_module.c::LoadConstantsFromBinary` (constants copy loop; 235 iterations for VITS) | `for (size_t c_id = 0; c_id < num_constants; ++c_id) { ... memcpy(constant->dl_tensor.data, data, bytes); }` — memcpy per constant | YES (build recipe = `-msimd128 -mbulk-memory`, memcpy lowers to `memory.copy` bulk-memory op) | **0 ms** — already at bulk-memory floor; GUEST-CONSTANTS-BULK-UPLOAD (shipped, gated) attacks the crossing-count axis, not the per-copy speed | HIGH | — | Non-opportunity for SIMD |
| 9 | `tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c::WGPU_FunctionRun` (per-kernel dispatch scaffolding — POD arg packing, handle-alias detection) | `for (uint32_t i = 0; i < num_pod_args; ++i)` — num_pod_args typically 5-15; `for i, j` alias-detection is O(n²) with n ≤ ~15 | YES (build recipe simd128 ON; LLVM autovec sees the loop and can vectorize the memcpy portions, though at n=15 the setup cost dominates SIMD savings) | **0 ms** — tiny loop counts, autovec win at n=15 is inside noise | HIGH | — | Non-opportunity for further SIMD work |
| 10 | JS-side WebGPU router coercions (`web/src/runtime/webgpu-host-impl.js`, `codec.js`) — e.g. `new Uint8Array(this._ab, off, sz)` + `out.set(view)` on mapped-range.read; `Uint8Array.from(data, cb)` on mapped-range.write | V8 auto-vectorizes typed-array `.set()` to native memcpy (SSE/AVX on x86, NEON on arm64) — inherently vector-shaped at the runtime level | YES (via V8 auto-lowering; not wasm SIMD but browser SIMD via native TypedArray ops) | **0 ms** — already at native memcpy floor | HIGH | — | Non-opportunity |
| 11 | JS-side WebGPU router int8→f32 / f16→f32 coercions | Do NOT exist in `web/src/runtime/*.js` — grep for `Int8Array\|Float32Array` on the coercion sites returns only `Uint8Array` byte views (all coercion happens inside WGSL or inside the wasm producer, never in JS) | N/A | **0 ms** | HIGH | — | Non-opportunity; caller's brief speculated these might exist — they don't |

**Ranking by projected wall save × confidence × cost:**
1. **None reaches P0** (>50 ms save at MEDIUM+ confidence + reasonable cost).
2. **Row 1 (SHA-256 SIMD)** would be P2 for cognition (axis closed by
   `3edc46f`) and P2 for wasmos-embedder/browser (memoize approach
   from #312 beats SIMD on cost + confidence).
3. **Row 2 (le_decode!)** is P3 — flip the build flag, take the tiny
   dividend if it materializes; not worth a dedicated bench pass.

---

## 3. Top-3 concrete opportunities

Only three candidates survive the "worth considering at all" bar.
Each is written with the impact band + cost + prerequisites the
caller asked for; none reach P0-P1 rank.

### 3.1 P3 — Enable `-C target-feature=+simd128` on cognition Rust wasm builds

**Estimated wall save:** ~0-5 ms per inference (LOW confidence; likely
noise-bounded at MobileNetV2 tensor sizes; TVM VITS decoder tensors
similar order).

**Confidence:** LOW — no hot loop in the current top-60 attribution is
autovectorizable-shape-and-big-enough to matter. The candidates are
the `le_decode!` / `chunk_le` byte→typed conversion loops in
`wasi-nn-{ort,tvm,executorch}-component/src/lib.rs` and the
`truncate_last_axis::trunc_typed!` chunk-extend loop in
`inference-provider-tvm/src/lib.rs`. Total input tensor decode wall
for MobileNetV2 (150k f32 = 600 KB input) is bounded at sub-1 ms
scalar; SIMD 4× would save sub-0.25 ms. Not measurable through the
current bench noise band (Pass-to-Pass median-of-medians variance
is ±100 ms at load 41-92).

**Cost:** ~1 hour.

**Mechanism.** Add `/Users/zacharywhitley/git/cognition/.cargo/config.toml`:
```toml
[target.wasm32-wasip1]
rustflags = ["-C", "target-feature=+simd128"]

[target.wasm32-unknown-unknown]
rustflags = ["-C", "target-feature=+simd128"]
```
(or equivalent per-target flag scoping). Rebuild all wasm-target
crates; verify emission with
`wasm-tools dump target/wasm32-wasip1/release/wasi-nn-ort-component.wasm | grep -c 'v128\\.'`
(expect >0 post-flip; current is 0). Verify correctness with the
existing ORT bench correctness gate (argmax=470) and TVM cosine
gate (≥ 0.9999).

**Blast radius.** Cognition-internal. Every consumer of the wasm
components running on V8 (Node 26.5, all supported browsers post-2021)
executes v128 natively; there is no runtime-side blocker anywhere in
the current deployment surface. Blast radius is one config file
and one build re-verify.

**Why P3 not P2.** The measured hot loops are all sub-1% of wall.
The projected save is inside bench noise. Landing this without a
concrete before/after A/B pair would fall into the G13/G16 trap
(shipping a mitigation whose "measurable outcome" is inside noise —
see [`perf-prediction-patterns.md`](perf-prediction-patterns.md) §4.5,
§4.6). If pursued, it should be paired with **a mechanism-first
walk** of the specific loop bytes emitted pre-flip vs post-flip
(G7 discipline: verify the mechanism, not just that the wall moved).

**Preserves G16.** The correctness surface is unchanged for
integer/logical loops (bitwise ops are shape-identical scalar vs
SIMD). For float SIMD (`f32x4` etc.), the result is bit-identical
for load/store/permute (only arithmetic reduction shape changes
last-ULP under non-associative fold), and the only float ops in
the candidate loops are `f32::from_le_bytes` / `to_le_bytes` which
are pure bit-cast — G16 safe.

### 3.2 P2 — SIMD SHA-256 backend for `sha2::soft::*` (upstream wasm-cm dep)

**Estimated wall save:**
- **On the current cognition adopt-path: ~0 ms** — the
  empty-registry short-circuit at
  `wasm-cm@3edc46f` (vendored `cognition@f445ae6`, 2026-08-12)
  already bypasses SHA-256 entirely. Cognition does not populate
  the registry.
- **On wasmos-embedder / wasmos-browser hosts** (which DO populate
  the registry via `wasmcm_provide_precompiled_module`): 30-70 ms
  save if SHA-256 SIMD were 4× faster than scalar, out of the ~100
  ms wall the pre-fix attribution measured. **Not measurable on any
  bench cognition ships today.**

**Confidence:** MEDIUM on the wasmos-side impact; LOW on projected
speedup (wasm SIMD SHA-256 is not a well-trodden path in the
RustCrypto ecosystem — `sha2` v0.10 has no wasm-SIMD backend at
all).

**Cost:** 3-5 days for a from-scratch implementation of the SHA-256
message-schedule + round-x4 batch using `core::arch::wasm32::v128`
intrinsics, or ~1 day if a well-tested upstream implementation
surfaces during the search. Would need to be either upstreamed to
RustCrypto (multi-quarter review cycle) or forked as a local
`sha256-wasm-simd` crate patched into wasm-cm.

**Mechanism.** SHA-256's per-block work is 64 message-schedule
words + 64 round updates. Wasm SIMD can do the schedule in ~16
`v128` operations (vs 64 scalar) and pack the round updates 4-wide.
Realistic speedup on wasm SIMD is 2-3× per block (vs the theoretical
4× — the round updates have register pressure that limits packing).

**Blast radius.** wasm-cm crate change; needs a wasm-cm point release
+ cognition-side re-vendor via `web/scripts/vendored-binaries.json`
bump. Same shape as Option B's landing (`af8c53e`).

**Why P2 not P0.** Two independent reasons:
1. **Axis closed for cognition** by the empty-registry skip
   (`wasm-cm@3edc46f`). Any post-vendor cognition profile will show
   SHA-256 dropping OUT of the top-N. G13 verification: the
   `cognition@f445ae6` commit updates the vendored wasm-cm to
   include this fix, so the next bench run is guaranteed to hit
   the fast path.
2. **Memoize approach (#312) beats SIMD on both confidence and
   cost** for the wasmos-side residual: MEMOIZE is HIGH confidence
   O(1) on hash-hit and LOW cost (~1 day); SIMD is LOW-MEDIUM
   confidence 2-4× (multi-day effort with a novel wasm-SIMD
   implementation). #312 should proceed with the memoize plan
   even after seeing this SIMD analysis — the confidence delta is
   larger than the speedup delta.

**Coordinate with #312:** if #312 lands the memoize approach on
wasmos-embedder, the SIMD SHA-256 lever loses its target entirely
(memoize O(1) cannot be beaten by SIMD's 2-4×). This SIMD candidate
is a **fallback** to consider only if memoize turns out to have low
hit rate in practice (LOW-confidence hypothesis: same module bytes
are re-hashed across sessions).

### 3.3 P3 — Verify tvm-rt-wasm SIMD dividend is actually landing

**Not a mitigation** — a **verification lever** to check that the
`-msimd128 -mbulk-memory` flags in `tvm-rt-wasm/CMakeLists.txt:46`
are producing v128 emissions in the shipped binary. If a build
regression silently disabled them, this doc would flag it.

**Cost:** ~30 minutes.

**Mechanism.** Post-build check:
```
wasm-tools dump ~/git/tegmentum/tvm-rt-wasm/build/wasi/tvm-rt-wasm.wasm \
  | grep -c 'v128\.' \
  | tee /tmp/tvm-rt-wasm-v128-count
```
Compare against a historical baseline. If count drops, investigate
whether a build-flag change or a wasi-sdk upgrade regressed the
emission.

**Why here at all.** Because tvm-rt-wasm is the ONE producer in the
chain that IS on the SIMD flag today; loss of the flag would silently
regress the tvm-rt-wasm interpreter loop wall by 2-4× at the C
runtime layer. Worth a one-liner verification recipe. Would live
in the tvm-rt-wasm repo, not cognition.

---

## 4. Confirmed non-opportunities

Recorded here so future agents don't re-propose them. Each has a
mechanism cited — G7 discipline.

**ORT-wasm C++ kernels** (`~/git/onnxruntime-wasm/src/execution_provider/*.cc`).
The compute lives in WGSL on the GPU (see the `kAddSameShapeWgsl`,
`kAddBroadcastWgsl`, `kF32ToI32Wgsl`, `kI32ToF32Wgsl` string constants
inside `add_kernel.cc`, `cast_kernel.cc`, etc.). The CPU-side C++ is
tensor shape/broadcast prep — `for (size_t i = 0; i < rank; ++i)`
loops where `rank` is 2-4 for MobileNetV2 (max 8 for exotic
architectures). Even 4× SIMD on a 4-iteration loop is a fixed few
nanoseconds — not measurable. The only CPU-side tensor copies are in
`browser_webgpu_data_transfer.cc::CopyTensor`, and all three arms
route through WebGPU crossings (`WriteBuffer`, `EncoderCopyBufferToBuffer`,
`ReadBuffer`) — no CPU memcpy loop. **SIMD in this codebase is a
category error on the current CPU/GPU split.**

**tvm-rt-wasm C runtime constants copy loop** (`relax_executable_module.c:258`,
`relax_vm.c` various `memcpy` calls). The build recipe (`CMakeLists.txt:46`)
already sets `-msimd128 -mbulk-memory`, so `memcpy` calls lower to
`memory.copy` bulk-memory operations. This is already at the bulk-memcpy
floor. GUEST-CONSTANTS-BULK-UPLOAD (shipped, gated OFF) attacks the
crossing-count axis, not the per-copy speed — orthogonal.

**tvm-rt-wasm dispatch scaffolding** (`webgpu_js_impl.c::WGPU_FunctionRun`
POD-arg packing and handle-alias detection at line 2074, 1451). Loop
counts (num_pod_args ≈ 5-15, num_handle_args ≈ 5-15) are too small for
SIMD to overcome its setup cost. Autovec sees them under simd128 ON
but can't produce a measurable win.

**JS-side WebGPU router coercions** (`web/src/runtime/webgpu-host-impl.js`
mapped-range.read/write, `web/src/runtime/codec.js` TAG_LIST_U8_VIEW
handling). V8 auto-lowers TypedArray `.set()` to native memcpy —
SSE/AVX on x86, NEON on arm64 — and `Uint8Array.from(data, cb)`
pattern in mapped-range.write. Already at the native memcpy floor.
The caller's brief speculated int8→f32 / f16→f32 conversions might
exist in JS — mechanistic walk (`grep -n "Int8Array\\|Float32Array"
web/src/runtime/*.js`) confirms they do not; all such coercions happen
inside WGSL (on GPU) or inside the wasm producer (ORT-wasm C++,
tvm-rt-wasm C), never in the JS router.

**wasi-nn-*-component tensor conversion** (`le_decode!` / `chunk_le`
macros). Confirmed regular-stride and autovectorizable, but the
tensor sizes at play (MobileNetV2 input = 150k f32 = 600 KB; output
= 1000 f32 = 4 KB) bound the absolute save at sub-1 ms per
compute() call. Not on the top-60 attribution. Would be picked up
by the P3 build-flag flip in §3.1 for free — no dedicated work
warranted.

**wasm-cm `codec.rs` marshal loops.** Option B's `ComponentValue::Bytes`
variant (`af8c53e`) collapsed the per-byte enum-boxing loop that was
the pre-ship hot path to a single `memory_write(memory, ptr, bytes)`
call inside `marshal.rs` (see `marshal.rs:1891` for the fast-path
guard, `2699` for the mirror). Post-Option-B this is native memcpy
on the host side — architectural floor.

**executorch-runtime-native `f16_bits_from_wit` / `f16_bits_to_wit`.**
Native arm64 binary — NEON via LLVM auto-vec is already firing. Not
in the wasm sweep scope.

---

## 5. Surprise findings

### 5.1 The SHA-256 opportunity closed itself between attribution and this sweep

The post-Option-B re-attribution captured SHA-256 as 9.24% of wasm
profile (~100 ms of 1078 ms warm). The next commit in the wasm-cm
tree — `3edc46f perf(runtime-guest): skip SHA-256 on empty
precompiled_registry` — landed the same day (2026-08-12) and was
vendored into cognition at `f445ae6`. Cognition's adopt path never
populates the registry, so the SHA-256 wall on post-vendor benches
will drop from ~9% to ~0%. **This is the single largest wasm-side
share on the post-Option-B top-9, and it's already gone from
cognition's benches.** Any future bench measuring the ORT adopt
warm wall should show a NEW top-N distribution with SHA-256 absent
— worth capturing as a post-`f445ae6` re-attribution pass to update
the mitigation ledger.

Impact on this SIMD sweep: the P1-candidate "SHA-256 SIMD" from
the caller's brief drops to P2 for cognition (axis closed) and
LOW confidence for the wasmos-side residual (memoize approach in
#312 beats SIMD).

### 5.2 The mitigation arc has collapsed the SIMD-shaped residual

Pre-mitigation-arc profiles almost certainly had SIMD-friendly hot
loops (marshal/codec/drop-glue traffic on `list<u8>`, dispatched
in scalar per-byte). Post-Option-B those same loops are 1% of the
profile they were 55% of — 55× collapse. The remaining wasm frames
are dominated by BTreeMap ops, hash rounds (about to disappear per
5.1), and long-tail sub-2%. **There isn't a big scalar-shaped hot
loop left to vectorize** in the wasm side of the cognition inference
stack. The Option B mitigation didn't just remove a bottleneck; it
architecturally reshaped what SIMD could ever touch here.

### 5.3 tvm-rt-wasm is the exception — it's already SIMD-on

`tegmentum/tvm-rt-wasm/CMakeLists.txt:46` sets `-msimd128 -mbulk-memory`
unconditionally under the WASI SDK branch. Every consumer of the
compiled tvm-rt-wasm binary is executing v128 instructions where LLVM
chose to emit them. This is the ONE producer in the cognition wasm
chain reaping the SIMD build dividend — and it lives in the crate
with the smallest share of the current warm wall (post-mitigation-arc,
TVM inference is ~761 ms at dip windows vs ORT's ~1078 ms; the
tvm-rt-wasm C runtime is one of many contributors, not the dominant
share). Even the "already SIMD" producer isn't visible in the top-N
because it's not the hot layer.

### 5.4 Non-wasm dominates by a wide margin

Post-Option-B top-9 (`ort-session-run-1.94s-investigation.md`
§"Symbolicated top-N"):
- `(program)` (Node runtime + Dawn/Metal native): 35.29%
- `(idle)` (JSPI unwind on GPU-fence await): 14.58%
- `(garbage collector)`: 6.27%
- `processImmediate` (Node event loop): 2.41%

That's 58.55% of profile that no wasm SIMD change can touch. The
addressable-by-wasm-SIMD ceiling — even under maximally optimistic
assumptions — is 100% × ~41% = ~440 ms of 1078 ms. And that ceiling
is not reachable because within the 41% wasm bucket most of the mass
is BTreeMap ops, control flow, resource-table lookups — not
SIMD-shaped work. The realistic ceiling is closer to sub-5% of wall,
consistent with the sub-1% per-candidate estimates above.

---

## 6. Coordination note

Concurrent agents (per caller brief):

- **#312 SHA-256 mitigation** (wasm-cm): can proceed with the memoize
  approach as originally scoped. This sweep's finding that SIMD
  SHA-256 is P2 on wasmos-side (LOW-MEDIUM confidence, multi-day
  cost) does NOT change the memoize plan — memoize is HIGH confidence
  O(1) at LOW cost. The two are complementary and the memoize
  approach should ship first. If it turns out to have low hit-rate
  post-ship, SIMD is available as fallback (§3.2). Additionally,
  the empty-registry short-circuit (`3edc46f`, already landed) has
  ALREADY closed the axis for cognition-adopt specifically — the
  wasmos-side memoize is the remaining lever.
- **#313 TVM deep-profile:** no collision. This sweep did not
  re-measure TVM. If #313's deep-profile surfaces new TVM-side hot
  loops that weren't visible in the ORT attribution, those may
  warrant a follow-up SIMD walk targeted at whatever axis emerges.
- **#314 G19 fold:** no collision (docs only).
- **#315 JS router-satisfier:** no collision. This sweep confirmed
  the JS-side WebGPU router coercions are already at native memcpy
  floor; nothing SIMD-shaped to add there.

---

## 7. Cross-reference back to the mitigation ledger

**Not adding a new row to [`perf-mitigation-plan.md`](perf-mitigation-plan.md)
§"Mitigation status ledger" § "Pending / scoped" table** — the ranking
above shows no P0/P1 candidate. Instead, add a **§"Pending / scoped"
follow-up pointer** row:

| ID | Repo | Doc ref | Expected save |
|---|---|---|---:|
| SIMD-BUILD-FLAG (cognition Rust wasm) — **P3, this sweep** | cognition | [`simd-opportunity-sweep.md`](simd-opportunity-sweep.md) §3.1 | ~0-5 ms per inference (LOW confidence; inside bench noise; free tag-along if any other work re-touches the build recipe) |

**No entry in the "Rejected" table** — nothing here is a rejected
mitigation, just a set of confirmed non-opportunities that already
sit at their architectural floor. The mechanism per non-opportunity
is in §4 for the audit trail.

---

## 8. Method (for reproducibility)

Recipe used for this sweep:

1. **State read.** `docs/perf-mitigation-plan.md` (2294 lines),
   `docs/ort-session-run-1.94s-investigation.md` §"Post-Option-B
   re-attribution" (topline table + top-9 breakdown),
   `docs/perf-prediction-patterns.md` §§G1-G18 (guardrails).

2. **Build recipe status per repo.**
   - `grep -rn "target-feature|simd128|-msimd128|RUSTFLAGS"` across
     each repo's `Cargo.toml`, `.cargo/config.toml`, `CMakeLists.txt`,
     `justfile`, build scripts.
   - Checked `build-wasi-sdk/CMakeCache.txt` for actual applied
     ORT-wasm SIMD flag state.
   - Checked wasmtime host `Config::new()` sites for opt-out.

3. **Hot-loop identification per candidate crate.**
   - `grep -n "memcpy\|for.*<.*len\|extend_from_slice\|copy_from_slice\|from_le_bytes"`
     across each crate's source.
   - Cross-referenced surviving candidates against the post-Option-B
     top-9 attribution to size wall share.

4. **Runtime executability check.** Verified V8 (Node 26.5) supports
   SIMD by default (has since V8 9.1, 2021); verified wasmtime 47's
   `Config::new()` defaults `wasm_simd(true)`. No runtime-side
   blocker anywhere.

5. **Confidence assignment.** Per
   [`perf-prediction-patterns.md`](perf-prediction-patterns.md) G3
   (>10× uncertainty = LOW), G7 (mechanistic > aggregate). Sizes are
   pessimistic — the caller's brief specifically called out "SIMD
   wins are notoriously variable" as G3-flag territory.

6. **G16 correctness pass.** For each proposed candidate, verified
   the SIMD implementation would produce shape-identical output:
   - `le_decode!` loops: pure bitcast (integer or IEEE-754 bit pattern
     load) — bit-identical scalar vs SIMD.
   - SHA-256: cryptographic function — any SIMD implementation must
     produce byte-identical output; the RustCrypto test vectors are
     the correctness gate.
   - No float arithmetic reductions in any candidate — the ULP-drift
     hazard cited in the caller's brief does not apply to any site
     in this sweep.
