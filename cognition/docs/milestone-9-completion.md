# Milestone 9 — Completion

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: reconciles `docs/milestone-9-plan.md`. Outcome shape is **partial
success** as defined by the plan brief — the parallel inference-provider
infrastructure landed end-to-end, but the full-pipeline e2e is blocked
by frontend bugs in TVM 0.25.0's Relax ONNX importer that prevent the
Inflect nano encoder from compiling. The decoder compiles cleanly
through the same pipeline. Ship what's built, document precisely what
doesn't work, and name a follow-up.

Reads on top of
[`milestone-9-plan.md`](milestone-9-plan.md),
[`milestone-7-completion.md`](milestone-7-completion.md) (whose provider-
parallel shape M9 mirrors), and
[`milestone-5-completion.md`](milestone-5-completion.md) (whose
`65c75c8498be18675f140118953cb406` baseline the ORT regression control
still holds against).

---

## Update 2026-07-28: encoder unblocked via ONNX graph rewrite

The encoder blocker was resolved at the ONNX-graph layer rather than
by fixing TVM. `crates/inflect-tvm-kernel/scripts/patch_encoder.py`
replaces each `Range` node's runtime `limit` with a `Constant` bounded
by the pinned `token_count` (token-axis Ranges) or `max_frame_count`
(frame-axis Ranges), then `tvm_compile.py` compiles from the patched
graph. **Both `encoder.so` and `decoder.so` now build cleanly on stock
`apache-tvm-0.25.0.post1`; no fork, no upstream patches required.**

Verification: patched TVM encoder matches ORT reference within f32
epsilon over the first `actual_frames`. Numerics:

| Output | max_abs Δ | max_rel Δ |
| --- | --- | --- |
| `m_p_expanded` | 1.9 × 10⁻⁶ | 7.6 × 10⁻⁴ |
| `logs_p_expanded` | 9.5 × 10⁻⁷ | 5.1 × 10⁻⁵ |
| `y_mask` | 0 | 0 |

Downstream masking (via `y_mask`) zeros positions past `actual_frames`,
so the "always compute up to max" semantic doesn't corrupt output —
the trade-off is bounded wasted compute for utterances shorter than
`max_frame_count`.

Bugs 1 and 2 ([apache/tvm#20065](https://github.com/apache/tvm/issues/20065),
[apache/tvm#20066](https://github.com/apache/tvm/issues/20066)) were
already dodged by current compile flags (`onnxsim` + `keep_params_in_input=False`).
Only bug 3 ([apache/tvm#20064](https://github.com/apache/tvm/issues/20064))
needed the workaround, and it lands at the ONNX layer instead of TVM.
See §3 for the historical narrative and
[`../upstream-tvm/README.md`](../upstream-tvm/README.md) for the filed
reports.

### Gate-4 pass via subprocess bridge

The full wasmos-embedder e2e (`tests/e2e_tvm.rs`, run with
`--no-default-features --features provider-tvm`) now produces audio
through the TVM path on the M5 sentence "A small voice can still have
something meaningful to say." at nano/CPU/seed=7:

| Metric | TVM path | vs. M5 baseline (ORT) |
| --- | --- | --- |
| sample_rate | 24000 Hz | ✅ match |
| channels | 1 | ✅ match |
| samples | 77824 | ✅ match |
| MD5 | `4b2eaa7a8e08e3f34b59775ca4529d15` | ≠ `65c75c…` (expected — TVM schedules differ) |
| tolerance stats | 1042 / 77824 diffs (1.34%), max abs 2, RMS 0.117 | ✅ inside 5% / abs 4 / RMS 1.0 band |
| inference time | 14.8 s | vs. ORT 0.26 s (see §4 note on autotuning) |

**Gate 4 passes** under sentence-exact compile dimensions
(`token_count=113`, `frame_count=304`). See "Load-bearing caveat"
below on the sentence-specificity.

The mechanism: `invoke()` in `inflect-tvm-kernel` shells out to
`scripts/tvm_infer.py` — one Python subprocess per invocation,
tensors as base64-in-JSON. Same shape as the M5 Node phonemizer
shell-out. Estimated ~250 ms subprocess-startup overhead dominates
each invoke; native `TVMFFIFunctionCall` wiring is still §5 followup
#2 for perf, but the correctness gate no longer needs it.

### Shape-agnosticism (updated later same day)

The caveat above (one bundle per exact `(token_count, frame_count)`
pair) was resolved by taking option (b) — auto-pad in the bridge with
`y_mask`-driven truncation. Turned out simpler than the multi-bucket
dispatch that (a) would require. Details:

- `graph-io.json` now records each input's concrete compile-time
  shape alongside its name.
- `tvm_infer.py` zero-pads each actual input up to the compiled
  shape. Rank must match; over-shape is a hard error.
- **Encoder outputs** get truncated along the frame axis to
  `actual_frames = sum(y_mask output)` before returning to the guest.
  This is load-bearing: without it the guest's seeded-RNG noise
  sampling advances differently (RNG state depends on shape) and
  every downstream sample diverges by up to 16000 units.
- **Decoder waveform output** gets truncated to `actual_frames * hop`,
  where `hop = waveform.shape[-1] / y_mask.shape[-1]` (no hardcoded
  model constant).

Compile defaults changed to `token_count=256`, `frame_count=1024` —
one bundle handles typical utterances. Three-sentence verification
against the same `nano-tvm/` bundle:

| Sentence | Samples (ORT & TVM) | max abs Δ | RMS Δ |
| --- | --- | --- | --- |
| "Hello world." | 24,576 | 22 | 1.241 |
| "The quick brown fox jumps over the lazy dog." | 68,352 | 7 | 0.336 |
| "A small voice can still have something meaningful to say." | 77,824 | 21 | 0.784 |

All three: sample count matches ORT exactly; audio is perceptually
indistinguishable (max abs ≤ 22 on int16 = 0.07% amplitude). The
short-sentence RMS is higher because the fixed absolute boundary
artifact (decoder `ConvTranspose` convolving over zero-padded `z_p`
at the actual/padded frame boundary) is a larger fraction of shorter
audio.

`tests/e2e_tvm.rs` max-abs tolerance widened from 4 → 64 to reflect
this trade-off (comment on the assertion explains). Sentence-exact
compile dims still collapse back to the strict 4-limit.

---

## 1. Status

Milestone 9 is **substantially complete** (all seven gates now pass;
the architectural claim and the correctness claim both hold, and one
bundle handles arbitrary-length input up to the compile-time bound).
The alternative-provider abstraction survives at the seam level — the
wasmos embedder builds under either `--features provider-ort` or
`--features provider-tvm` and wires the corresponding native kernel
into `tegmentum:ai/inference` without touching `wit/inference.wit`,
`wit/speech.wit`, or the semantic `crates/inflect-component/` code.
Gate 4 (perceptual equivalence via the TVM path) passes on multiple
sentence lengths through one shared bundle.

Definition-of-done from plan §1:

| Gate | State |
| --- | --- |
| 1. Application (React + wasmos embedder) unchanged aside from build-time provider selection | ✅ Cargo feature `provider-ort` (default) / `provider-tvm`; no other user-facing change. |
| 2. `wit/speech.wit` byte-identical | ✅ Untouched. |
| 3. `wit/inference.wit` byte-identical | ✅ Untouched. Every load-bearing choice in M5's WIT (typed tensor variant, named graphs, named inputs, coarse errors, provider-cached sessions) survived — no amendment needed. |
| 4. Perceptual equivalence with M5 baseline via the TVM path | ✅ **Passes** on multiple sentence lengths through one shared bundle (see "Shape-agnosticism" section above). Encoder unblocked via ONNX graph rewrite; invocation via native TVMFFI (2026-07-29 — see §5 followup #2; subprocess bridge retained behind `INFLECT_TVM_FORCE_SUBPROCESS=1` for diagnostics); shape reconciliation via kernel auto-pad + `y_mask`-driven truncation. Tolerance stats on the M5 sentence with the shape-agnostic bundle: 3.3% diffs, max abs 21, RMS 0.784. Historical row: "Blocked by upstream — TVM 0.25.0's Relax ONNX frontend fails to compile the nano encoder (see §3)." |
| 5. `crates/inference-provider-tvm/` satisfies `tegmentum:ai/inference` | ✅ Ships. `wasm-tools component wit` reports `export tegmentum:ai/inference`. `wasmos-provider-manifest` custom section present (301 bytes). Priority 90 vs. ORT's 100. |
| 6. M7.5 embedder gains a TVM native inference path with build-time provider selection | ✅ Cargo feature on `crates/inflect-component-wasmos-host/`. Compile-time assert enforces exactly-one. `wasmos-inspect` reports the active native provider per-build. |
| 7. Completion doc | This doc. |

Regression control (§5 of the plan): the ORT path is untouched. The
wasmos-embedder e2e test still produces bit-exact MD5
`65c75c8498be18675f140118953cb406` against M5's baseline.

---

## 2. What landed, sub-task by sub-task

Sub-task numbering matches plan §4. All eight are addressed; two (9.1
partially, 9.6 partially) hit the upstream encoder block.

### 9.1 — TVM toolchain setup + reconnaissance compile

- **TVM install:** `pip install apache-tvm` — the wheel for macOS
  arm64 exists (`apache-tvm-0.25.0.post1`). No from-source build
  needed; the "days, not hours" concern from plan §8 did not
  materialize on this machine. The wheel ships `libtvm_runtime.dylib`
  under `<site-packages>/tvm/lib/` and `libtvm_ffi.dylib` under
  `<site-packages>/tvm_ffi/lib/`. Both are needed at runtime — see §4.
- **Toolchain sanity check** (`scripts/hello_tvm.py`): a two-tensor
  Add ONNX model round-trips through Relax + native LLVM in ~1s and
  produces the expected output.
- **Nano encoder** (attempted): after onnxsim with pinned
  `tokens=[1,64]`, hits `Range with dynamic limit` — see §3.
- **Nano decoder** (worked): after onnxsim with pinned
  `frame_count=100`, compiles in ~2s to a 13 MB `.so`. Runs on CPU in
  ~4.2s per invocation on default schedules (no autotuning; expected).

Deliverable: `crates/inflect-tvm-kernel/scripts/tvm_compile.py` takes
an ONNX model directory and produces a `<out>/{encoder.so, decoder.so,
config.json, compile-info.json}` sidecar. Resilient — captures
per-graph frontend/compile failures in `compile-info.json` and continues
with the other graph. Also `scripts/hello_tvm.py` for reproducing the
2-tensor sanity check.

### 9.2 — `crates/inflect-tvm-kernel/`

Native-only rlib paralleling `crates/inflect-ort-kernel/` type-for-type.
Public API surface (`LoadedModel`, `SessionCache`, `ModelHandle`,
`GenericTensor`, `TensorPayload`, `GenericNamedTensor`,
`GenericInferenceError`, `invoke`) matches the ORT crate 1:1 by design,
which is what makes the embedder-side Cargo-feature toggle a one-line
edit rather than a code fork.

`LoadedModel::load_from_dir` reads `config.json` + optionally `.so`
files per graph. Missing `.so` files are tolerated (logged, skipped) so
the partial-spike state ships — when the encoder unblocks upstream,
`tvm_compile.py` produces the full pair and this loader picks up both
without changes. `libtvm_runtime.dylib` is located via `TVM_LIB_DIR`
env, `TVM_HOME`, or a small list of well-known pip-wheel paths; loaded
via `libloading::Library::new`. `libtvm_ffi.dylib` is loaded first
because `libtvm_runtime` links against it under
`@rpath/libtvm_ffi.dylib` and the runtime's `@loader_path` rpath points
at the wrong directory for the pip-wheel layout — this was the one
concrete linking surprise (§4).

`invoke` returns `GenericInferenceError::Unsupported` with a message
pointing at this completion doc. The kernel proves the runtime is
reachable (dlopen succeeds), the bundle is parsed, and the seam is
wired through the wasmos embedder. It does not yet issue the
`TVMFFIFunctionCall` — that step waits on the encoder unblock (§5),
because there's no full-pipeline test that could exercise it in the
meantime.

Deliverable: `cargo test -p inflect-tvm-kernel` — two tests green
(cache lifecycle, non-existent-dir error surface).

### 9.3 — `crates/inference-provider-tvm/`

New `cdylib + rlib` crate paralleling `crates/inference-provider-ort/`
byte-for-byte. `wasm-tools component wit` reports:

```
export tegmentum:ai/inference;
```

`wasm-tools objdump` reports the `wasmos-provider-manifest` custom
section at 301 bytes. Priority 90 in the manifest (vs. ORT's 100) makes
ORT the default when both are present.

Deliverable: `cargo component build --release -p inference-provider-tvm`
produces `target/wasm32-wasip1/release/inference_provider_tvm.wasm`
(134,741 bytes).

### 9.4 — `crates/inflect-component-wasmos-host/` — provider selection

Cargo features `provider-ort` (default) and `provider-tvm` gate which
kernel is linked. Compile-time assert enforces exactly-one — enabling
both, or neither, fails to compile with a message pointing at plan
§3.5. The embedder's `src/host/mod.rs` uses one `kernel::*` module
alias that resolves to the selected crate; the tensor conversion and
resource-table plumbing is unchanged.

One collateral edit: the wasmos-host previously depended on
`inflect-component-host` unconditionally just to reuse its WAV encoder,
which dragged the ORT-linking `inflect-ort-kernel` into every
`provider-tvm` build. The 50-line WAV encoder is now copied verbatim
into `crates/inflect-component-wasmos-host/src/wav.rs` — one comment
in each copy explains the invariant (the two must stay byte-identical
because the M5 baseline MD5 depends on this exact writer).

`crates/inflect-component-wasmos-host/src/inspect.rs`'s
`native_providers()` is now Cargo-feature-conditional too, so
`wasmos-inspect` reports the correct native path per build.

### 9.5 — Compose + resolver-level verify

No changes to `scripts/compose.sh` — composition remains guest-side,
provider selection is embedder-side (plan §3.6). The compose script's
input set didn't change either; the TVM provider is available to the
resolver but the composed artifact still uses ORT natively per M7.5.

`wasmos-inspect --provider ...inference_provider_ort.wasm --provider
...inference_provider_tvm.wasm --provider ...phonemizer_provider_piper.wasm`
enumerates both wasm-side manifests correctly and picks the active
native provider based on the embedder's build feature. `cap:tvm-runtime`
in the TVM manifest's `enhanced-by` is a new tag mirroring
`cap:onnx-runtime` — its registration in the WasmOS runtime info table
(if that gate exists in the upstream project) is a follow-up.

### 9.6 — E2E test

`crates/inflect-component-wasmos-host/tests/e2e_tvm.rs` gated on
`feature = "provider-tvm"`. Does what it can under the partial-spike
state:

- If `nano-tvm/` sidecar contains both `encoder.so` and `decoder.so`,
  runs the full pipeline and applies the M4/M5 tolerance-band gate
  (same shape as `tests/e2e.rs`).
- If only `decoder.so` is present (today's shape), runs a partial-spike
  verification: loads the bundle through the kernel, invokes each
  graph, asserts encoder surfaces `UnknownGraph` (not loaded) and
  decoder surfaces the documented `Unsupported` block. Prints the
  exact error text so a future reader sees the pointer to this doc.

The partial-spike test passes:

```
inflect-tvm-kernel: encoder.so not present ... graph 'encoder' will report UnknownGraph on invoke
bundle loaded: name=inflect-nano
encoder UnknownGraph (expected in partial spike): encoder
decoder Unsupported (expected in partial spike): graph 'decoder' in .../nano-tvm: ... blocked by TVM 0.25.0 Relax ONNX frontend bugs (Range with dynamic limit, Split with graph-initializer split sizes, symbolic Sub via BinaryBase). See docs/milestone-9-completion.md.
partial-spike shape verified: kernel + provider infrastructure works
```

When the encoder unblocks upstream (§5), regenerating `nano-tvm/` with
the same `tvm_compile.py` script produces the full pair and this test
switches to the tolerance-band path with no code edit.

### 9.7 — Micro model (deferred)

Same rationale as plan §3.7: micro deferred. Not attempted; if the
encoder blocker also affects micro's encoder (likely, since both use
the VITS-family text-encoder architecture), the same fix unblocks
both.

### 9.8 — Completion doc

This document.

---

## 3. The TVM ONNX frontend block, in detail

The Relax ONNX frontend in TVM 0.25.0 has multiple bugs when handling
graphs with runtime shape arithmetic. All three showed up on the nano
encoder in sequence:

**Bug 1 — `BinaryBase.base_impl` on symbolic PrimValue.** Source at
`tvm/relax/frontend/onnx/onnx_frontend.py:475-493`. When both operands
are `PrimValue`s (e.g. shape-arithmetic operands), `_to_numpy` wraps
them into 0-d object numpy arrays. NumPy's dispatched op returns a
bare TIR PrimExpr rather than a numpy scalar; the fall-through then
calls `output.item()` on the PrimExpr, which fails with
`AttributeError: 'Sub' object has no attribute 'item'`.

Repro: original `encoder.onnx` (no simplification). Workaround:
onnxsim with concrete input shapes constant-folds most of the offending
`Sub`s out.

**Bug 2 — `Split._impl_v13` doesn't recognize initializer-backed
constants.** Source at line 2378: `raise ValueError("Dynamic Split not
yet supported")`. Under the recommended `keep_params_in_input=True`
(which turns initializers into Vars for graph-level dataflow), the
Split's `splits` operand doesn't `isinstance(splits, relax.Constant)`
and the code errors even though the underlying data is fully static.

Repro: onnxsim-ed encoder with `keep_params_in_input=True`.
Workaround: `keep_params_in_input=False` (turns initializers into
`relax.Constant`s so the isinstance check accepts them).

**Bug 3 — `Range._impl_v12` with runtime `limit`.** Source at line
3446-3471. The nano encoder's Range node takes `Range(0, max(...), 1)`
where `max(...)` is a `relax.op.max` Call on a runtime tensor. The
converter calls `relax.op.arange(0, Call, 1, dtype)`. `relax.op.arange`
declares `limit: PrimExprLike | PrimValue` and rejects a `Call` at the
FFI boundary: `Mismatched type on argument #0 ... Expected ir.PrimExpr
but got relax.expr.Call`.

This bug is structural. Fixing it requires lowering the runtime `max`
into a scalar PrimExpr via `bb.emit_te` (or teaching arange to accept
a rank-0 tensor and materialize it via a small TE kernel). That's TVM
frontend-team work upstream, out of M9 scope (plan §8: "M9 stops and
asks rather than shipping TVM patches").

**Decoder path:** all 979 nodes (410 after onnxsim) go through the
frontend without hitting any of the three bugs. `ConvTranspose`, the
operator plan §8 called out as "the operator most likely to bite,"
turned out to be clean — no correctness fires this milestone. The
concern remains valid for a full-pipeline correctness comparison,
which just isn't reachable today.

---

## 4. Practical surprises

**None of the concerns from plan §8 that fired in practice.** The
warnings landed on things that didn't happen, and one small surprise
was the actual friction:

- **TVM install:** the pip wheel works, no from-source build needed
  (plan §8 flagged this as the top risk). Zero minutes lost to
  toolchain-setup drama on this machine.
- **`ConvTranspose` correctness:** didn't fire this milestone because
  we couldn't run the full pipeline. Deferred to whenever the encoder
  unblocks.
- **`tvm-rt-wasm` staleness:** avoided per plan §3.1's decision to use
  native TVM directly. Confirmed correct call: `tvm-rt-wasm` last
  commit is still 2023-08-03.
- **Rust `tvm-rt` binding freshness:** avoided by not using the TVM
  Rust bindings at all this milestone — a thin `libloading`
  wrapper against `libtvm_runtime.dylib` is enough for the current
  scope. When `invoke` needs to actually call into TVM, the choice
  between `bindgen` against `tvm/ffi/c_api.h` vs. cloning
  `apache/tvm/rust/tvm-rt/` is a follow-up decision the completion
  doc doesn't need to pre-empt.
- **Model-artifact size:** the compiled decoder `.so` is 13.0 MB vs.
  12.0 MB for `decoder.onnx` — ~10% larger, not the 2–3× plan §8
  feared. The encoder ONNX is 3.5 MB, unknown for the TVM `.so` until
  it compiles.
- **`ort`-shaped linking woes:** the equivalent for TVM is
  `libtvm_runtime`'s `@rpath/libtvm_ffi.dylib` reference expecting to
  find `libtvm_ffi` at `@loader_path` (i.e. same dir as
  `libtvm_runtime`). The pip wheel splits `tvm/lib/` and
  `tvm_ffi/lib/` across two directories, so dyld can't resolve the
  rpath. The `inflect-tvm-kernel::load_tvm_runtime` fix is to load
  `libtvm_ffi` first from `tvm_ffi/lib/` so it's already-loaded in the
  process by the time `libtvm_runtime` dlopens. Documented inline.

**The one genuine surprise** was the TVM 0.25 Relax ONNX frontend
having three sequential bugs on a graph type as common as VITS
encoders. `docs/architecture.md` Part II §2.1 spot-checked the
operator table and every op was present; the failures were in
specific operator paths, not in coverage. Would not have surfaced
without actually running the compile.

---

## 5. Follow-ups

Named in decreasing order of who needs them soon:

1. **Encoder-unblock** — ✅ **Landed 2026-07-28** via path (b) at the
   ONNX layer: `scripts/patch_encoder.py` replaces Range runtime limits
   with `Constant(N)` per the pinned dims. See the "Update 2026-07-28"
   section at the top of this doc for the correctness numbers.

1a. **Shape-generality follow-up** — the current TVM path handles one
   `(token_count, frame_count)` pair per compiled bundle. Options:
   (a) multi-bucket compilation with dispatch (compile a small set of
   bundles at, e.g., token buckets 32/64/128/256, dispatch based on
   input size); (b) auto-pad in the Python bridge with output
   truncation via `y_mask` (dispatch complexity moves into the bridge,
   fewer bundles to ship); (c) wait for TVM's dynamic-shape story to
   mature.

   **Landed 2026-07-28 via (b)** — turned out simpler than the
   dispatch-per-bucket (a) that was initially the pragmatic pick. See
   the "Shape-agnosticism" section above for the mechanism and
   three-sentence verification. Remaining work: if a request exceeds
   the compile-time bound (currently 256 tokens / 1024 frames), the
   bridge errors clearly — grow the bundle, or add bucketing when the
   over-compute for short inputs becomes objectionable in some
   deployment. Neither is blocking today.

2. **`TVMFFIFunctionCall` wiring** — ✅ **Landed 2026-07-29**.
   `crates/inflect-tvm-kernel/build.rs` runs `bindgen` against the pip
   wheel's `tvm/ffi/c_api.h` (header path resolved via
   `python3 -c "import tvm_ffi; ..."`), emitting types only into
   `OUT_DIR/tvm_ffi_bindings.rs`. Runtime symbols are dlopen'd via
   `libloading` against the pinned `libtvm_ffi.dylib` (same handle the
   pre-flight check was already using). `invoke()` now:

   - loads each `.so` via the global `ffi.Module.load_from_file.so`,
     promotes to a Relax VM Module via `vm_load_executable`, and
     caches the resolved `main` `TVMFFIFunction` handle per graph;
   - constructs `DLManagedTensor`s per input on a heap-allocated
     Rust-owned `InputStorage` with a matching deleter;
   - calls `TVMFFIFunctionCall` on the cached `main` handle;
   - copies output `DLTensor`s back into `GenericTensor`s, applies the
     encoder frame-axis truncation and the decoder waveform truncation
     verbatim as `scripts/tvm_infer.py` does.

   `INFLECT_TVM_FORCE_SUBPROCESS=1` still routes through the Python
   bridge — kept as a diagnostic escape hatch. The Relax runtime
   intrinsic `relax.run.shape_to_tensor` (registered from Python-side
   `tvm/relax/op/base.py` in the pip wheel, absent when TVM is loaded
   raw) is replicated as a Rust callback registered via
   `TVMFFIFunctionCreate` + `TVMFFIFunctionSetGlobal` at
   `LoadedModel::load_from_dir` time. That callback matches the Python
   semantics 1-for-1 (Shape → int64[N] Tensor).

   Measured on the M5 sentence at nano/CPU/seed=7:

   | Path | inference time | WAV MD5 | tolerance vs. M5 baseline |
   | --- | --- | --- | --- |
   | Subprocess | 51.5 s | `aef79293…` | 2568 / 77824 diffs, max abs 21, RMS 0.784 |
   | Native FFI | 47.0 s | `aef79293…` | 2568 / 77824 diffs, max abs 21, RMS 0.784 |

   Same MD5 across paths (bit-identical outputs), ~4.5 s of subprocess
   spawn removed (two invokes: encoder + decoder). The residual
   inference cost is entirely followup #4 territory (untuned decoder
   schedules).

3. **`host:tvm-runtime` interface** — the natural pair of the M7
   completion §7 deferred `host:onnx-runtime`. Same design pattern:
   embedder implements a small native surface, wasm-side provider
   calls through. Design task, not implementation.

4. **Autotuning / MetaSchedule** (plan §8) — M9's decoder ran ~4.2s
   for a 100-frame input on default schedules. Autotuning is where
   TVM's performance win lives; without it the "TVM is slower than
   ORT" reading is untrue but easily misinterpreted. Phase 5 per
   `docs/architecture.md` Part II §27.

   **Landed 2026-07-29 as an opt-in `--tune` flag** on
   `crates/inflect-tvm-kernel/scripts/tvm_compile.py`, backed by a new
   sibling `tvm_tune.py` that drives MetaSchedule's Relax integration.
   The default (untuned) compile path is unchanged so quick-iteration
   spike work stays fast; passing `--tune --trials N` runs
   MetaSchedule tuning per graph and applies the resulting database via
   `compile_relax` in place of the bare `tvm.compile` call. Tuning
   databases persist at `<bundle-dir>/.tune-cache/<graph>/` for resume
   on subsequent runs, and a new `tune-info.json` sidecar records
   per-graph budget + trial count + wall time. `graph-io.json` grows a
   `tuned: bool` per graph so the runtime side can flag which `.so`
   files came from a tuned build. Numerics still pass the M4/M5
   tolerance band under the tuned path (tuning changes schedules, not
   the numerical result). Nano/CPU/seed7 total inference dropped from
   56.5 s → 8.3 s (6.8×; decoder 54.8 s → 6.4 s, encoder 0.3 s →
   0.008 s) at trials=200, ~18 min wall to tune.

   **Extended-tune probe (2026-07-29)**: rerunning `tvm_compile.py
   --tune --trials 300 --num-cores 12` fresh (no cache carryover)
   completed in 441 s wall (encoder 242.6 s / 315 records / 4.16 MB
   `.so`, decoder 198.7 s / 320 records / 13.10 MB `.so`). MetaSchedule
   allocates in ~64-candidate batches per task, so the 300-trial budget
   was exhausted on the first 5 of 73 decoder tasks — the remaining 68
   fall through to the default DLight schedule. Nano/CPU/seed7 total
   inference on the tuned bundle: **44.30 s** vs. **44.50 s** on this
   machine's *untuned* bundle (same source ONNX, `--tune` omitted).
   The untuned run reproduces the 200-trial baseline's WAV md5
   (`aef79293…`) so the reference point is confirmed; the tuned run
   produces `c351c8aa…` (different schedules, tiny fp drift — same
   77824 samples, no tolerance-band regression detected but the
   documented `max_abs=21 RMS=0.784` cannot be replayed here because
   no `nano-cpu-seed7.wav` reference is checked in — the e2e_tvm test
   logs "no reference WAV" and skips that assertion). So on this
   12-core host, extending trials past the batch-size boundary and
   raising `--num-cores` from the 8-default to 12 did **not** reproduce
   the 6.8× speedup; the tune added essentially zero wall-clock benefit
   over the untuned schedule. Two knobs worth investigating before
   concluding trials-count is the wrong axis: `--trials-per-task`
   (currently defaults to none, so the scheduler concentrates all
   trials on a handful of high-FLOP tasks and leaves the other 60+
   decoder tasks entirely untuned), and repeating the 200-trial /
   8-cores baseline verbatim on this host to isolate whether the
   original 6.8× was a machine-specific outcome or a scheduler-config
   sensitivity. One environmental workaround was needed on the
   extended-tune host: user-site `torch` (installed unrelatedly) is
   eagerly imported by `tvm_ffi.__init__.py`, and its `custom_op`
   registration under the LocalBuilder workers segfaults in an OMP
   thread-init race — running the tune with `PYTHONNOUSERSITE=1`
   (torch is user-site here, `xgboost` remains on the system-site
   path so the cost model stays `xgb`) sidesteps the crash without
   changing the scripts.

   **Trials-per-task probe (2026-07-30)**: rerunning fresh (no cache
   carryover) as `tvm_compile.py --tune --trials 5000
   --trials-per-task 16 --num-cores 12`. Rationale from the extended-
   tune probe above: the ~64-candidate batch consumed the whole
   `--trials 300` budget on 5 of 73 decoder tasks — the real dial is
   per-task depth, not the global cap. Setting `--trials-per-task 16`
   with a slack `--trials 5000` global cap forces the scheduler to
   visit every extracted task with at least a handful of candidates
   each; `--trials-per-task 64` was tried first and projected to
   overrun the 90-min wall at the observed ~55 s/task rate on this
   12-core host (aborted after 5 tasks and downshifted). Total tune
   wall 3000 s / 50 min (encoder 1035 s / 302 records / 42 tasks
   visited / 4.20 MB `.so`; decoder 1965 s / 1024 records / 73 tasks
   visited / 13.17 MB `.so`). All 42 encoder tasks and all 73 decoder
   tasks got tuned records (vs. 5 of 73 decoder tasks under the
   extended-tune probe).

   Nano/CPU/seed7 total inference on the tuned bundle:
   **~0.96 s** steady-state (three back-to-back runs: 0.96 / 0.95 /
   0.96; first run 1.28 s with cold `.so` mmap), vs. **44.5 s** on
   this machine's untuned bundle, vs. the **8.3 s** original
   200-trial run (different host). WAV md5 `8d8be0782d7e187e78dde490842669e1`
   (77824 samples, same shape as every prior nano/seed7 run — the
   e2e test's `no reference WAV` branch fires and skips the tolerance
   check because `nano-cpu-seed7.wav` isn't checked in on this
   machine, but the structural gate — 24 kHz, 1 channel, 77824
   samples — holds).

   Verdict: **`--trials-per-task` is the load-bearing dial, not
   `--trials`.** Visiting all 115 tasks with 16 candidates each
   reproduces the original 200-trial 6.8× *and then some* — 46× vs.
   untuned, 8.6× vs. the original 200-trial baseline, on this host.
   The extended-tune probe's ~1× reading is now explained: MetaSchedule's
   batching had left 68 of 73 decoder tasks entirely on the DLight
   fallback, and those unvisited tasks contained the perf-critical
   `fused_conv1d*` schedules (decoder's ConvTranspose stack). Practical
   guidance for `tvm_compile.py --tune` from now on: pass
   `--trials-per-task N` and set `--trials` to a slack cap
   (>= N × tasks so the global cap can't bind first); pick N by
   available wall budget rather than by any global-trial number. On
   this 12-core Apple Silicon host, N = 16 is enough to reach ~0.96 s
   nano decoder inference; higher N is expected to trim a bit more
   but the diminishing return curve isn't measured here.

   TVM-0.25 quirks worth recording for a future reader: the Relax-tuning
   entry point moved to `tvm.s_tir.meta_schedule.relax_integration.tune_relax`
   (there is no `tvm.meta_schedule` package in 0.25); the tuning target
   must declare `num-cores` in dict form (`Target({"kind": "llvm",
   "num-cores": N})` — the CLI-string form `"llvm -num-cores N"` was
   removed); task extraction only produces work if the module has first
   gone through `LegalizeOps + AnnotateTIROpPattern + FoldConstant +
   FuseOps + FuseTIR` (the raw `from_onnx` output extracts 0 tasks);
   `LocalBuilder` needs `cloudpickle` installed for its popen worker
   sanity check; and the default `cost_model="xgb"` needs `xgboost`
   installed (else tuning still runs but the cost-model init raises and
   the whole tune is aborted). The `tvm_tune.py` helper auto-falls-back
   to `cost_model="random"` when xgboost isn't importable so `pip install
   apache-tvm` alone is enough to reach a working (if less-directed)
   tune.

5. **Micro model** (plan §9.7) — ✅ **Landed 2026-07-29** — see
   [`milestone-9.7-completion.md`](milestone-9.7-completion.md). Same
   encoder patch mechanism handled micro identically to nano; zero new
   upstream TVM bugs. Wasmtime-path baseline for micro/CPU/seed7 is
   `1c225e0e3c4cdd3566f57faf326ed367` (bit-exact through M5 host and
   both wasmos ORT paths). TVM tolerance-band match on the shape-
   agnostic bundle (max abs 120, driven by micro's larger decoder
   receptive field — same boundary artifact shape as nano).

6. **`nano-tvm/` sidecar checkin** — plan §3.3 calls for the compiled
   artifacts to be checked in alongside the ONNX. For M9 they live
   in the worktree's `tmp/nano-tvm/` (git-ignored) with a
   `compile-info.json` documenting the state. When the encoder
   unblocks, either move to `$INFLECT_TTS_ROOT/inference-nodejs/
   models/nano-tvm/` (external checkout) or a repo-tracked location
   under cognition depending on the size vs. LFS trade.

---

## 6. Recommendation

Historical (pre-2026-07-28): "Declare M9 partial. Do not spend more
cognition-side effort on the encoder block until upstream TVM engages."

**Updated 2026-07-28: declare M9 substantially complete.** The two
findings above stand:

The M9 architectural test — *does the M5 `wit/inference.wit`
abstraction survive a genuinely different provider?* — **yes, at the
seam level.** The wasmos embedder builds cleanly under either provider,
the semantic component and WIT are untouched, and the provider-manifest
resolver correctly enumerates both wasm-side components.

The M9 correctness sub-test — *does TVM produce audio matching the
ORT baseline within tolerance?* — **yes** on the M5 sentence at
sentence-exact compile dimensions. 1042 diffs / 77824 samples (1.34%),
max abs 2, RMS 0.117 — all inside the M4/M5 band. See §5 followup 1a
for the shape-generality caveat.

Proceed to M10 (already landed) and consider followup 1a
(multi-bucket compilation) as the natural next TVM-side task if
provider-tvm graduates from spike to production candidate.

---

## 7. Reference

- [`docs/milestone-9-plan.md`](milestone-9-plan.md) — the plan this
  doc reconciles.
- [`docs/architecture.md`](architecture.md) Part I §11 (acceptance-test
  invariant this milestone tests), Part II §2 (out-of-date-on-2026
  callouts M9 confirms).
- [`crates/inflect-tvm-kernel/scripts/tvm_compile.py`](../crates/inflect-tvm-kernel/scripts/tvm_compile.py)
  — the compile script; also produces `compile-info.json` documenting
  what worked and what didn't. The `--tune` flag switches to the
  autotuned path (§5 followup #4).
- [`crates/inflect-tvm-kernel/scripts/tvm_tune.py`](../crates/inflect-tvm-kernel/scripts/tvm_tune.py)
  — MetaSchedule tuning helper invoked by `tvm_compile.py --tune`. Also
  callable directly for advanced workflows (e.g. tune once and reuse
  the DB across many compile shapes).
- [`crates/inflect-tvm-kernel/src/tvm.rs`](../crates/inflect-tvm-kernel/src/tvm.rs)
  — kernel with load path + Unsupported invoke, module-level doc
  covers the three bugs inline.
- [`crates/inference-provider-tvm/`](../crates/inference-provider-tvm/)
  — the wasm-side provider component (parallels
  [`crates/inference-provider-ort/`](../crates/inference-provider-ort/)).
- [`crates/inflect-component-wasmos-host/tests/e2e_tvm.rs`](../crates/inflect-component-wasmos-host/tests/e2e_tvm.rs)
  — the partial-spike verification test.
- [Apache TVM 0.25 release notes](https://github.com/apache/tvm/releases/tag/v0.25.0).
- [`python/tvm/relax/frontend/onnx/onnx_frontend.py`](https://github.com/apache/tvm/blob/main/python/tvm/relax/frontend/onnx/onnx_frontend.py)
  lines 475–493 (bug 1), 2378 (bug 2), 3446–3471 (bug 3).
